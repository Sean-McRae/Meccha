//! The one shared CDP screencast: acquire / release
//! refcounting over `/screencast` viewers and `/stream` consumers,
//! retargeting to the focused tab, teardown, frame acks, the shot-cast idle
//! timer, stale-frame re-arming and the frame-fed capture and wait
//! primitives the actions use.
//!
//! MUST PRESERVE (each confirmed live in the contract):
//! - `state.locks.screencast` serializes only the read-decide-write
//!   transitions, never a viewer's lifetime (a rapid reconnect otherwise
//!   races a late `stopScreencast` and freezes the new viewer).
//! - Acks are sent detached ([`CdpClient::send_detached`]), never awaited on
//!   the event path; without acks Chrome throttles the cast.
//! - Teardown nulls the cast target AND closes every `/screencast` viewer,
//!   or the next session's viewers never get a frame.
//! - Retarget after every `/act` dispatch (tab switches, `target=_blank`
//!   focus moves, closed tabs).
//! - A stale cast (> 500 ms) is re-armed with stop+start, then a direct
//!   capture: casts go quiet after navigations.
//! - A scaled frame is never served as a screenshot.
//!
//! Deliberate fix (not in the contract): a screenshot is only served from a frame
//! Chrome captured after everything the page had done by the time of the
//! call was on screen ([`painted_at`]). The contract took the next frame pushed, or
//! the one a re-arm brings; both can still show the page from before the
//! change (or before the navigation), since a repaint takes two to three
//! animation frames to get from the page into the cast.
//!
//! [`CdpClient::send_detached`]: crate::CdpClient::send_detached

use crate::cursor::Covered;
use super::frames::{mean_box, region_box, round1};
use super::pyval::{browser_exc, no_root_client};
use super::{stream_state, StreamState};
use crate::daemon_state::{now, DaemonState};
use crate::pyfmt;
use crate::session::Page;
use crate::traits::ActionError;
use crate::{BrowserEvent, BrowserInstance, EventFilter};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// `Page.startScreencast` params, exactly.
pub fn cast_params() -> Value {
    json!({"format": "jpeg", "quality": 70, "everyNthFrame": 1})
}

/// `SHOT_FRAME_LIVE_MS`: a frame this young means the page is repainting.
pub const SHOT_FRAME_LIVE_MS: f64 = 40.0;

/// The shot-cast's fixed consumer token (`_SHOT_CAST['token']`).
const SHOT_TOKEN: u64 = 0;

/// What a `/screencast` viewer's socket task receives.
pub enum ViewerMsg {
    /// One pushed frame: the base64 JPEG as CDP sent it.
    Frame(Arc<String>),
}

struct Viewer {
    id: u64,
    tx: mpsc::Sender<ViewerMsg>,
    close: Option<oneshot::Sender<()>>,
}

/// A registered `/screencast` viewer: frames arrive on `frames`; `closed`
/// fires when teardown closes it (`ws.close()`, code 1000).
pub struct ViewerHandle {
    pub id: u64,
    pub frames: mpsc::Receiver<ViewerMsg>,
    pub closed: oneshot::Receiver<()>,
}

/// Screencast bookkeeping (`_SCREENCAST_CDP`, `_SCREENCAST_CLIENTS`,
/// `_STREAM_CLIENTS`, `_SHOT_CAST`).
pub struct Cast {
    /// `_SCREENCAST_CDP`: the page whose session is casting.
    target: Mutex<Option<Page>>,
    /// The registered `Page.screencastFrame` handler (cdp_use keeps one per
    /// method; registering replaces it).
    handler: Mutex<Option<JoinHandle<()>>>,
    viewers: Mutex<Vec<Viewer>>,
    clients: Mutex<HashSet<u64>>,
    next_token: AtomicU64,
    /// `(generation, timer)` of the shot-cast idle timer.
    shot_timer: Mutex<(u64, Option<JoinHandle<()>>)>,
    /// The focus watcher ([`watch_focus`]) and the instance it watches.
    focus_watch: Mutex<Option<(Weak<BrowserInstance>, JoinHandle<()>)>>,
    /// Holds back clip-sized frames ([`SizeGate`]).
    size_gate: Mutex<SizeGate>,
    /// The size a tab was given (`viewport_size`), by its session: what its
    /// frames have instead of the configured viewport.
    sizes: Mutex<HashMap<String, (u32, u32)>>,
    /// The store's frame id when the current cast started (cleared once a
    /// newer frame arrived): until then the latest frame may be another
    /// tab's ([`ensure_fresh_frame`] waits for the new cast's first frame).
    started_at_frame: Mutex<Option<u64>>,
}

impl Default for Cast {
    fn default() -> Self {
        Cast {
            target: Mutex::new(None),
            handler: Mutex::new(None),
            viewers: Mutex::new(Vec::new()),
            clients: Mutex::new(HashSet::new()),
            next_token: AtomicU64::new(1),
            shot_timer: Mutex::new((0, None)),
            focus_watch: Mutex::new(None),
            size_gate: Mutex::new(SizeGate::default()),
            sizes: Mutex::new(HashMap::new()),
            started_at_frame: Mutex::new(None),
        }
    }
}

/// Deliberate fix (not in the contract): while a clipped `Page.captureScreenshot`
/// runs, Chrome's screencast pushes clip-sized frames (50x50, 50x31, ...)
/// whose metadata reports the clip as the device (`deviceWidth: 50`), so
/// The contract's `_frame_scale` reads them as full 1:1 frames and the store
/// serves a tiny crop as "the page". The gate compares each frame's
/// metadata size with the viewport the cast knows (the configured
/// emulated viewport, else the first frame's) and holds back frames of
/// another size until that size persists ([`SizeGate::ADOPT_FRAMES`]
/// frames over [`SizeGate::ADOPT_AFTER`]): a real resize is adopted, a
/// capture's transient frames never are. Held-back frames are still acked.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SizeGate {
    reference: Option<(i64, i64)>,
    pending: Option<((i64, i64), Instant, u32)>,
}

impl SizeGate {
    pub const ADOPT_FRAMES: u32 = 3;
    pub const ADOPT_AFTER: Duration = Duration::from_millis(1000);

    /// A gate expecting `viewport` (CSS px), or the first frame's size.
    pub fn new(viewport: Option<(u32, u32)>) -> Self {
        SizeGate {
            reference: viewport.map(|(w, h)| (w as i64, h as i64)),
            pending: None,
        }
    }

    /// `(deviceWidth, deviceHeight)` of a frame's metadata, rounded.
    pub fn key(meta: &Value) -> Option<(i64, i64)> {
        let dim = |k: &str| meta.get(k).and_then(pyfmt::py_float).filter(|d| *d > 0.0).map(|d| d.round() as i64);
        Some((dim("deviceWidth")?, dim("deviceHeight")?))
    }

    /// Whether to keep a frame of size `key` seen at `now`.
    pub fn admit(&mut self, key: Option<(i64, i64)>, now: Instant) -> bool {
        let Some(key) = key else {
            return true;
        };
        match self.reference {
            None => {
                self.reference = Some(key);
                true
            }
            Some(r) if r == key => {
                self.pending = None;
                true
            }
            Some(_) => match &mut self.pending {
                Some((k, since, n)) if *k == key => {
                    *n += 1;
                    if *n >= Self::ADOPT_FRAMES && now.duration_since(*since) >= Self::ADOPT_AFTER {
                        self.reference = Some(key);
                        self.pending = None;
                        true
                    } else {
                        false
                    }
                }
                _ => {
                    self.pending = Some((key, now, 1));
                    false
                }
            },
        }
    }
}

impl Cast {
    /// The gate for a cast of this tab.
    fn gate_for(&self, state: &DaemonState, page: &Page) -> SizeGate {
        let given = self.sizes.lock().unwrap().get(page.session_id()).copied();
        SizeGate::new(given.or(state.browser.config().viewport))
    }

    /// `_SCREENCAST_CDP` (a clone of the page handle).
    pub fn target(&self) -> Option<Page> {
        self.target.lock().unwrap().clone()
    }
    /// The casting page's session id, if casting.
    pub fn session_id(&self) -> Option<String> {
        self.target().map(|p| p.session_id().to_string())
    }
    fn set_handler(&self, h: Option<JoinHandle<()>>) {
        let old = std::mem::replace(&mut *self.handler.lock().unwrap(), h);
        if let Some(old) = old {
            old.abort();
        }
    }
    /// A fresh consumer token (a `/stream` socket, a tool stream, one
    /// `frame_wait_change` call).
    pub fn new_token(&self) -> u64 {
        self.next_token.fetch_add(1, Ordering::Relaxed)
    }
    /// `_STREAM_CLIENTS.add(token)`.
    pub fn add_client(&self, token: u64) {
        self.clients.lock().unwrap().insert(token);
    }
    /// `_STREAM_CLIENTS.discard(token)`.
    pub fn discard_client(&self, token: u64) {
        self.clients.lock().unwrap().remove(&token);
    }
    /// Number of `/stream` consumers (tokens).
    pub fn client_count(&self) -> usize {
        self.clients.lock().unwrap().len()
    }
    /// Number of `/screencast` viewers.
    pub fn viewer_count(&self) -> usize {
        self.viewers.lock().unwrap().len()
    }
    pub(crate) fn no_consumers(&self) -> bool {
        self.viewers.lock().unwrap().is_empty() && self.clients.lock().unwrap().is_empty()
    }
    /// `_SCREENCAST_CLIENTS.add(ws)`: register a viewer.
    pub fn add_viewer(&self) -> ViewerHandle {
        let id = self.new_token();
        // A few frames of buffering, then the fan-out waits for the viewer
        // (the contract awaits each `ws.send_str`, which drains the socket).
        let (tx, frames) = mpsc::channel(4);
        let (ctx, closed) = oneshot::channel();
        self.viewers.lock().unwrap().push(Viewer {
            id,
            tx,
            close: Some(ctx),
        });
        ViewerHandle { id, frames, closed }
    }
    /// `_SCREENCAST_CLIENTS.discard(ws)`.
    pub fn remove_viewer(&self, id: u64) {
        self.viewers.lock().unwrap().retain(|v| v.id != id);
    }
}

/// Take the window's cursor away while the agent looks, and whether there was
/// one to see.
async fn cover(state: &DaemonState) -> Option<(Covered, bool)> {
    let instance = state.instance()?;
    Some(instance.cursor()?.cover().await)
}

/// Removes a consumer token when dropped and releases the cast, so a
/// cancelled caller still runs the contract's `finally: discard; release`.
pub struct ConsumerGuard {
    state: Arc<DaemonState>,
    token: u64,
    done: bool,
    /// The agent looks at these frames: without the window's cursor.
    covered: Option<Covered>,
}

impl ConsumerGuard {
    /// Register a new consumer (`_STREAM_CLIENTS.add(token)`).
    pub async fn new(state: &Arc<DaemonState>) -> Self {
        let ss = stream_state(state);
        let token = ss.cast.new_token();
        ss.cast.add_client(token);
        ConsumerGuard {
            state: state.clone(),
            token,
            done: false,
            covered: cover(state).await.map(|(c, _)| c),
        }
    }
    /// [`screencast_acquire_watched`], and no older frame with the cursor
    /// in it is left to read.
    pub async fn acquire(&self) -> Result<(), ActionError> {
        screencast_acquire_watched(&self.state).await?;
        if self.covered.is_some() {
            if let Some(painted) = painted_at(&self.state).await {
                frame_painted_after(&self.state, painted, false).await;
            }
        }
        Ok(())
    }
    pub fn token(&self) -> u64 {
        self.token
    }
    /// `finally: _STREAM_CLIENTS.discard(token); await _screencast_release()`.
    pub async fn release(mut self) {
        self.done = true;
        stream_state(&self.state).cast.discard_client(self.token);
        screencast_release(&self.state).await;
    }
}

impl Drop for ConsumerGuard {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        stream_state(&self.state).cast.discard_client(self.token);
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let state = self.state.clone();
            rt.spawn(async move { screencast_release(&state).await });
        }
    }
}

/// `_on_screencast_frame` registered for `page` (the handler is
/// bound to the session it was registered for: acks go there).
fn spawn_frame_handler(ss: Arc<StreamState>, page: Page) -> JoinHandle<()> {
    // Subscribed before the caller starts the cast, so the first frame is
    // never missed. Like cdp_use's root-client handler, not filtered by
    // session.
    let mut events = page.cdp().subscribe(EventFilter::method("Page.screencastFrame"));
    tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            on_screencast_frame(&ss, &page, &ev.params).await;
        }
    })
}

/// Store the frame,
/// fan it out to every `/screencast` viewer (dropping dead ones), then ack
/// it on a detached task.
async fn on_screencast_frame(ss: &StreamState, page: &Page, params: &Value) {
    let frame_num = params.get("sessionId").cloned().unwrap_or(Value::Null);
    let Some(data) = params.get("data").and_then(Value::as_str) else {
        return;
    };
    let meta = params
        .get("metadata")
        .filter(|m| pyfmt::truthy(m))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let keep = ss.cast.size_gate.lock().unwrap().admit(SizeGate::key(&meta), Instant::now());
    if !keep {
        ack_screencast_frame(page, frame_num);
        return;
    }
    let data = ss.frames.push(data.to_string(), meta);
    let viewers: Vec<(u64, mpsc::Sender<ViewerMsg>)> = ss
        .cast
        .viewers
        .lock()
        .unwrap()
        .iter()
        .map(|v| (v.id, v.tx.clone()))
        .collect();
    let mut dead = Vec::new();
    for (id, tx) in viewers {
        if tx.send(ViewerMsg::Frame(data.clone())).await.is_err() {
            dead.push(id);
        }
    }
    if !dead.is_empty() {
        ss.cast.viewers.lock().unwrap().retain(|v| !dead.contains(&v.id));
    }
    ack_screencast_frame(page, frame_num);
}

/// Never awaited.
pub fn ack_screencast_frame(page: &Page, frame_num: Value) {
    page.cdp().send_detached(
        "Page.screencastFrameAck",
        json!({"sessionId": frame_num}),
        Some(page.session_id()),
    );
}

/// `S['session'].get_or_create_cdp_session(focus=True)`: the focused tab.
/// Not time-bounded (cancelling it mid-flight corrupts the session
/// manager). No live browser is browser-use's root-client assertion.
async fn focused_session(state: &DaemonState) -> Result<Page, ActionError> {
    let inst = state.instance().ok_or_else(no_root_client)?;
    if !inst.is_alive() {
        return Err(no_root_client());
    }
    inst.focused_page().await.map_err(browser_exc)
}

/// This tab is `w` x `h` from now on: its frames come in that size, and what
/// the store holds of it is of the past.
pub fn tab_sized(state: &DaemonState, page: &Page, w: u32, h: u32) {
    let ss = stream_state(state);
    ss.cast.sizes.lock().unwrap().insert(page.session_id().to_string(), (w, h));
    if ss.cast.target().is_some_and(|t| t.session_id() == page.session_id()) {
        *ss.cast.size_gate.lock().unwrap() = ss.cast.gate_for(state, page);
        *ss.cast.started_at_frame.lock().unwrap() = Some(ss.frames.id());
    }
}

/// Start the shared cast for the first
/// consumer of either kind; a no-op while one runs.
pub async fn screencast_acquire(state: &DaemonState) -> Result<(), ActionError> {
    let ss = stream_state(state);
    let _g = state.locks.screencast.lock().await;
    if ss.cast.target().is_none() {
        let page = focused_session(state).await?;
        *ss.cast.size_gate.lock().unwrap() = ss.cast.gate_for(state, &page);
        *ss.cast.started_at_frame.lock().unwrap() = Some(ss.frames.id());
        ss.cast.set_handler(Some(spawn_frame_handler(ss.clone(), page.clone())));
        page.send("Page.startScreencast", cast_params())
            .await
            .map_err(browser_exc)?;
        *ss.cast.target.lock().unwrap() = Some(page);
    }
    Ok(())
}

/// Stop the cast once no viewer and no
/// stream consumer remains. Errors swallowed.
pub async fn screencast_release(state: &DaemonState) {
    let ss = stream_state(state);
    let _g = state.locks.screencast.lock().await;
    if ss.cast.no_consumers() {
        let page = ss.cast.target.lock().unwrap().take();
        if let Some(page) = page {
            let _ = page.send("Page.stopScreencast", Value::Null).await;
            ss.cast.set_handler(None);
        }
    }
}

/// Point a running cast at the tab that is
/// focused now (a no-op when nothing casts or the session is the same).
/// Only the new `startScreencast` error propagates; /act swallows it.
pub async fn screencast_retarget(state: &DaemonState) -> Result<(), ActionError> {
    let ss = stream_state(state);
    let _g = state.locks.screencast.lock().await;
    let Some(old) = ss.cast.target() else {
        return Ok(());
    };
    let new = match focused_session(state).await {
        Ok(p) => p,
        Err(_) => return Ok(()),
    };
    if new.session_id() == old.session_id() {
        return Ok(());
    }
    let _ = old.send("Page.stopScreencast", Value::Null).await;
    *ss.cast.size_gate.lock().unwrap() = ss.cast.gate_for(state, &new);
    *ss.cast.started_at_frame.lock().unwrap() = Some(ss.frames.id());
    ss.cast.set_handler(Some(spawn_frame_handler(ss.clone(), new.clone())));
    new.send("Page.startScreencast", cast_params())
        .await
        .map_err(browser_exc)?;
    *ss.cast.target.lock().unwrap() = Some(new);
    Ok(())
}

/// Called by /start (after killing a prior
/// session) and /stop. Clears the store (ids kept), stops the cast (bounded
/// 5 s), and closes every `/screencast` viewer. `/stream` consumers stay
/// registered (the contract does not close those sockets).
/// [`screencast_acquire`], then [`watch_focus`].
pub async fn screencast_acquire_watched(state: &Arc<DaemonState>) -> Result<(), ActionError> {
    screencast_acquire(state).await?;
    watch_focus(state);
    Ok(())
}

/// Retarget the cast whenever the agent focus moves, whatever moved it.
/// The contract retargets after each /act dispatch only (the control package keeps that call);
/// this also covers a `switch` sent as a stream `act` and any other focus
/// move. One watcher per browser instance; it ends with the instance's
/// event bus (or the state), and [`screencast_retarget`] is a no-op when
/// nothing is casting or the cast is already on the focused tab.
pub fn watch_focus(state: &Arc<DaemonState>) {
    let Some(inst) = state.instance() else {
        return;
    };
    let ss = stream_state(state);
    let mut slot = ss.cast.focus_watch.lock().unwrap();
    if let Some((w, h)) = slot.as_ref() {
        if !h.is_finished() && w.upgrade().is_some_and(|i| Arc::ptr_eq(&i, &inst)) {
            return;
        }
    }
    if let Some((_, h)) = slot.take() {
        h.abort();
    }
    let mut rx = inst.events();
    let weak = Arc::downgrade(state);
    let task = tokio::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            let retarget = match rx.recv().await {
                Ok(BrowserEvent::FocusChanged { .. }) | Err(RecvError::Lagged(_)) => true,
                Ok(BrowserEvent::BrowserStopped { .. }) | Err(RecvError::Closed) => return,
                Ok(_) => false,
            };
            if retarget {
                let Some(st) = weak.upgrade() else {
                    return;
                };
                let _ = screencast_retarget(&st).await;
            }
        }
    });
    *slot = Some((Arc::downgrade(&inst), task));
}

pub async fn teardown_screencast(state: &DaemonState) {
    let ss = stream_state(state);
    shot_cast_clear(&ss);
    if let Some((_, h)) = ss.cast.focus_watch.lock().unwrap().take() {
        h.abort();
    }
    ss.frames.reset();
    {
        let _g = state.locks.screencast.lock().await;
        let page = ss.cast.target.lock().unwrap().take();
        if let Some(page) = page {
            let _ = tokio::time::timeout(
                Duration::from_secs(5),
                page.send("Page.stopScreencast", Value::Null),
            )
            .await;
        }
        ss.cast.set_handler(None);
    }
    let viewers: Vec<Viewer> = std::mem::take(&mut *ss.cast.viewers.lock().unwrap());
    for mut v in viewers {
        if let Some(c) = v.close.take() {
            let _ = c.send(());
        }
    }
}

/// Keep the capture cast armed for
/// `SHOT_CAST_IDLE_S` more seconds.
pub fn shot_cast_touch(state: &Arc<DaemonState>) {
    let ss = stream_state(state);
    ss.cast.add_client(SHOT_TOKEN);
    let idle = ss.config().shot_cast_idle_s;
    let mut slot = ss.cast.shot_timer.lock().unwrap();
    if let Some(old) = slot.1.take() {
        old.abort();
    }
    slot.0 += 1;
    let gen = slot.0;
    let st = state.clone();
    slot.1 = Some(tokio::spawn(async move {
        tokio::time::sleep(Duration::try_from_secs_f64(idle.max(0.0)).unwrap_or(Duration::MAX / 4)).await;
        let ss = stream_state(&st);
        {
            let mut slot = ss.cast.shot_timer.lock().unwrap();
            if slot.0 != gen {
                return; // a later touch owns the timer now
            }
            slot.1 = None;
            ss.cast.discard_client(SHOT_TOKEN);
        }
        screencast_release(&st).await;
    }));
}

pub fn shot_cast_clear(ss: &StreamState) {
    ss.cast.discard_client(SHOT_TOKEN);
    let mut slot = ss.cast.shot_timer.lock().unwrap();
    slot.0 += 1;
    if let Some(t) = slot.1.take() {
        t.abort();
    }
}

/// Whether the shot-cast currently holds the cast armed.
pub fn shot_cast_armed(ss: &StreamState) -> bool {
    ss.cast.clients.lock().unwrap().contains(&SHOT_TOKEN)
}

/// Re-arm a stale cast
/// (stop + start, 0.5 s each, then 0.25 s for a frame), else capture
/// directly (1 s) and push that. Never fails; bounded at about 2.25 s.
pub async fn ensure_fresh_frame(state: &DaemonState, max_age_ms: Option<f64>) {
    let ss = stream_state(state);
    let Some(page) = ss.cast.target() else {
        return;
    };
    // Deliberate fix (not in the contract): right after the cast started or moved
    // to another tab, the store still holds the previous cast's frame
    // (possibly another tab's, and young enough to pass the age check).
    // Wait (bounded) for the new cast's first frame.
    let started = *ss.cast.started_at_frame.lock().unwrap();
    if let Some(start) = started {
        if ss.frames.id() <= start {
            ss.frames.wait_frame_after(start, Duration::from_secs(1)).await;
        }
        if ss.frames.id() > start {
            let mut slot = ss.cast.started_at_frame.lock().unwrap();
            if *slot == Some(start) {
                *slot = None;
            }
        }
    }
    let limit = max_age_ms.unwrap_or_else(|| ss.config().frame_stale_ms);
    if ss.frames.age_ms() < limit {
        return;
    }
    let before = ss.frames.id();
    if rearm(&page).await {
        ss.frames.wait_frame_after(before, Duration::from_millis(250)).await;
    }
    if ss.frames.id() == before {
        capture_into_store(&ss, &page).await;
    }
}

/// How many animation frames a change needs to be on screen. Chrome starts
/// the main frame of the 4th only after committing the 3rd, which waited for
/// the 2nd to be activated, which waited for the 1st (the one holding the
/// change) to be drawn. Measured on Chrome 1280x800 (240 changes, plain and
/// 6x throttled): the last frame with the old picture was captured before
/// the 3rd.
const PAINT_FRAMES: u32 = 4;

/// Longest wait for those animation frames, and for the cast to push.
const PAINT_WAIT: Duration = Duration::from_secs(1);

/// The time (ms since the epoch, Chrome's clock, as in the frame metadata's
/// `timestamp`) by which everything the casting page has done so far is on
/// screen. `None` when the page paints no frames: a dialog blocks it, it is
/// hidden, or its script runs for over [`PAINT_WAIT`].
async fn painted_at(state: &DaemonState) -> Option<f64> {
    let page = stream_state(state).cast.target()?;
    if crate::input::pending_dialog(state, page.instance()).is_some() {
        return None;
    }
    let work = async {
        // An isolated world: the page may have replaced requestAnimationFrame.
        let frame = page.main_frame_id().await.ok()?;
        let world = page
            .send("Page.createIsolatedWorld", json!({"frameId": frame, "worldName": "meccha-paint"}))
            .await
            .ok()?;
        let js = format!(
            "document.hidden ? null : new Promise((done) => {{ let n = {PAINT_FRAMES}; \
const f = () => --n < 0 ? done(Date.now()) : requestAnimationFrame(f); f(); }})"
        );
        let r = page
            .send(
                "Runtime.evaluate",
                json!({"expression": js, "contextId": world.get("executionContextId")?,
                       "awaitPromise": true, "returnByValue": true}),
            )
            .await
            .ok()?;
        r.pointer("/result/value").and_then(Value::as_f64)
    };
    tokio::time::timeout(PAINT_WAIT, work).await.ok()?
}

/// Whether the latest frame was captured at or after `painted` (ms).
fn captured_after(ss: &StreamState, painted: f64) -> bool {
    ss.frames.has_data()
        && ss
            .frames
            .meta()
            .get("timestamp")
            .and_then(Value::as_f64)
            .is_some_and(|t| t * 1000.0 >= painted)
}

/// Wait up to `timeout` for a frame captured at or after `painted`.
async fn wait_captured_after(ss: &StreamState, painted: f64, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let seen = ss.frames.id();
        if captured_after(ss, painted) {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || !ss.frames.wait_frame_after(seen, left).await {
            return captured_after(ss, painted);
        }
    }
}

/// Make the latest frame one captured at or after `painted`: a repainting
/// page pushes one itself, a quiet one is re-armed (Chrome then captures the
/// current picture), else it is captured directly.
async fn frame_painted_after(state: &DaemonState, painted: f64, repainting: bool) -> bool {
    let ss = stream_state(state);
    let Some(page) = ss.cast.target() else {
        return false;
    };
    let own = Duration::from_millis(if repainting { 60 } else { 0 });
    if wait_captured_after(&ss, painted, own).await {
        return true;
    }
    if rearm(&page).await && wait_captured_after(&ss, painted, PAINT_WAIT).await {
        return true;
    }
    capture_into_store(&ss, &page).await
}

/// Stop and start the cast (0.5 s each): Chrome then pushes the current
/// picture even if nothing repaints.
async fn rearm(page: &Page) -> bool {
    let t = Duration::from_millis(500);
    page.send_timeout("Page.stopScreencast", Value::Null, t).await.is_ok()
        && page.send_timeout("Page.startScreencast", cast_params(), t).await.is_ok()
}

/// Capture directly (1 s) and push that with the last frame's metadata.
async fn capture_into_store(ss: &StreamState, page: &Page) -> bool {
    let params = json!({"format": "jpeg", "quality": 70});
    let r = page.send_timeout("Page.captureScreenshot", params, Duration::from_secs(1)).await;
    let Some(data) = r.ok().and_then(|r| r.get("data").and_then(Value::as_str).map(str::to_string)) else {
        return false;
    };
    ss.frames.push(data, ss.frames.meta());
    true
}

/// The full viewport from the frame store as
/// `(jpeg_bytes, {id, age_ms, source})`, or None (the caller captures
/// directly). Keeps the cast armed for `SHOT_CAST_IDLE_S`.
pub async fn frame_capture(state: &Arc<DaemonState>) -> Option<(Vec<u8>, Value)> {
    state.instance()?;
    let covered = cover(state).await;
    shot_cast_touch(state);
    if screencast_acquire_watched(state).await.is_err() {
        return None;
    }
    let ss = stream_state(state);
    let before = ss.frames.id();
    match painted_at(state).await {
        Some(painted) => {
            // Pushed at least twice meanwhile: more frames are on their way.
            let repainting = ss.frames.id() >= before + 2 && ss.frames.age_ms() <= SHOT_FRAME_LIVE_MS;
            if !frame_painted_after(state, painted, repainting).await {
                return None;
            }
        }
        // The page cannot repaint now (a dialog blocks it, it is hidden or
        // its script hangs), so what is on screen is current: the contract's rule.
        None if covered.as_ref().is_some_and(|(_, drawn)| *drawn) => return None,
        None => {
            let live = ss.frames.has_data() && ss.frames.age_ms() <= SHOT_FRAME_LIVE_MS;
            if !live {
                ensure_fresh_frame(state, Some(SHOT_FRAME_LIVE_MS)).await;
            } else {
                let seen = ss.frames.id();
                ss.frames.wait_next(seen, 0.06).await;
            }
        }
    }
    let snap = ss.frames.latest().ok()??;
    if snap.scale() != 1.0 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(snap.data.as_bytes())
        .ok()?;
    Some((
        bytes,
        json!({"id": snap.id, "age_ms": round1((now() - snap.ts) * 1000.0), "source": "screencast"}),
    ))
}

/// Mean absolute per-channel difference (`sum(abs(a - b)) / 3`).
fn mean_abs(a: [u8; 3], b: [u8; 3]) -> f64 {
    (0..3).map(|c| (a[c] as i32 - b[c] as i32).abs()).sum::<i32>() as f64 / 3.0
}

/// `_frame_wait_change(cx, cy, w, h, timeout_seconds, threshold)`,
/// the pushed-frame fast path of `wait_for_visual_change`: wait for the
/// region's mean colour to move by `threshold`, after settling the baseline
/// (quiet 60 ms, capped at 300 ms). None when no frame can be had.
pub async fn frame_wait_change(
    state: &Arc<DaemonState>,
    cx: f64,
    cy: f64,
    w: f64,
    h: f64,
    timeout_s: f64,
    threshold: f64,
) -> Option<Value> {
    let guard = ConsumerGuard::new(state).await;
    let out = frame_wait_change_inner(state, &guard, cx, cy, w, h, timeout_s, threshold).await;
    guard.release().await;
    out
}

#[allow(clippy::too_many_arguments)] // `frame_wait_change`'s, and its guard
async fn frame_wait_change_inner(
    state: &Arc<DaemonState>,
    guard: &ConsumerGuard,
    cx: f64,
    cy: f64,
    w: f64,
    h: f64,
    timeout_s: f64,
    threshold: f64,
) -> Option<Value> {
    guard.acquire().await.ok()?;
    ensure_fresh_frame(state, None).await;
    let ss = stream_state(state);
    let first = ss.frames.latest().ok()??;
    let mut p = Map::new();
    p.insert("x".into(), json!(cx - w / 2.0));
    p.insert("y".into(), json!(cy - h / 2.0));
    p.insert("w".into(), json!(w));
    p.insert("h".into(), json!(h));
    let mean = |snap: &super::Snap| -> Option<[u8; 3]> {
        let b = region_box(&p, &snap.img, snap.scale()).ok()?;
        Some(mean_box(&snap.img, b))
    };
    let mut seen = first.id;
    let mut baseline = mean(&first)?;
    let t_settle = Instant::now();
    let mut last_change = t_settle;
    while last_change.elapsed() < Duration::from_millis(60) && t_settle.elapsed() < Duration::from_millis(300) {
        if !ss.frames.wait_next(seen, 0.06).await {
            break;
        }
        let snap = ss.frames.latest().ok()??;
        seen = snap.id;
        let nxt = mean(&snap)?;
        if mean_abs(baseline, nxt) >= 1.0 {
            baseline = nxt;
            last_change = Instant::now();
        }
    }
    let mut current = baseline;
    let t0 = Instant::now();
    let budget = timeout_s.clamp(f64::MIN, 30.0).max(0.1);
    let deadline = t0 + Duration::from_secs_f64(budget);
    let report = |changed: bool, current: [u8; 3]| {
        json!({
            "changed": changed,
            "elapsed_ms": pyfmt::py_round_int(t0.elapsed().as_secs_f64() * 1000.0),
            "before": baseline,
            "after": current,
            "via": "pushed-frames",
        })
    };
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        if !ss.frames.wait_frame_after(seen, remaining).await {
            break;
        }
        let snap = ss.frames.latest().ok()??;
        seen = snap.id;
        current = mean(&snap)?;
        if mean_abs(baseline, current) >= threshold {
            return Some(report(true, current));
        }
    }
    Some(report(false, current))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_gate_holds_back_clip_frames_and_adopts_real_resizes() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let full = SizeGate::key(&json!({"deviceWidth": 1280, "deviceHeight": 800.0}));
        let clip = SizeGate::key(&json!({"deviceWidth": 50, "deviceHeight": 31}));
        assert_eq!(full, Some((1280, 800)));
        assert_eq!(SizeGate::key(&json!({"deviceWidth": 0})), None, "no size: not gated");
        let mut g = SizeGate::new(Some((1280, 800)));
        assert!(g.admit(full, at(0)));
        // A capture's clip-sized frames, however many, inside the window.
        for i in 1..6 {
            assert!(!g.admit(clip, at(i * 50)), "clip frame {i}");
        }
        assert!(g.admit(full, at(400)));
        assert!(!g.admit(clip, at(450)), "the pending clip size was reset");
        assert!(g.admit(None, at(460)));
        // A real resize persists: adopted after the window.
        let resized = SizeGate::key(&json!({"deviceWidth": 800, "deviceHeight": 600}));
        assert!(!g.admit(resized, at(1000)));
        assert!(!g.admit(resized, at(1500)));
        assert!(g.admit(resized, at(2100)), "adopted");
        assert!(!g.admit(full, at(2200)), "the old size is now the odd one out");
        // Without a configured viewport the first frame sets the reference.
        let mut g = SizeGate::new(None);
        assert!(g.admit(clip, at(0)));
        assert!(!g.admit(full, at(10)));
    }
}
