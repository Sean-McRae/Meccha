//! The one shared CDP screencast: acquire / release refcounting over its
//! consumers, retargeting to the focused tab, frame acks.
//!
//! MUST PRESERVE (each confirmed live in the contract):
//! - `state.locks.screencast` serializes only the read-decide-write
//!   transitions, never a consumer's lifetime (the next one otherwise
//!   races a late `stopScreencast` and never gets a frame).
//! - Acks are sent detached ([`CdpClient::send_detached`]), never awaited on
//!   the event path; without acks Chrome throttles the cast.
//!
//! [`CdpClient::send_detached`]: crate::CdpClient::send_detached

use crate::capture::browser_exc;
use crate::cursor::Covered;
use super::{stream_state, StreamState};
use crate::daemon_state::DaemonState;
use crate::pyfmt;
use crate::session::Page;
use crate::traits::ActionError;
use crate::{BrowserEvent, BrowserInstance, EventFilter};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

/// `Page.startScreencast` params, exactly.
pub fn cast_params() -> Value {
    json!({"format": "jpeg", "quality": 70, "everyNthFrame": 1})
}

/// Screencast bookkeeping (`_SCREENCAST_CDP`, `_STREAM_CLIENTS`).
pub struct Cast {
    /// `_SCREENCAST_CDP`: the page whose session is casting.
    target: Mutex<Option<Page>>,
    /// The registered `Page.screencastFrame` handler (cdp_use keeps one per
    /// method; registering replaces it).
    handler: Mutex<Option<JoinHandle<()>>>,
    clients: Mutex<HashSet<u64>>,
    next_token: AtomicU64,
    /// The focus watcher ([`watch_focus`]) and the instance it watches.
    focus_watch: Mutex<Option<(Weak<BrowserInstance>, JoinHandle<()>)>>,
    /// Holds back clip-sized frames ([`SizeGate`]).
    size_gate: Mutex<SizeGate>,
    /// The size a tab was given (`viewport_size`), by its session: what its
    /// frames have instead of the configured viewport.
    sizes: Mutex<HashMap<String, (u32, u32)>>,
}

impl Default for Cast {
    fn default() -> Self {
        Cast {
            target: Mutex::new(None),
            handler: Mutex::new(None),
            clients: Mutex::new(HashSet::new()),
            next_token: AtomicU64::new(1),
            focus_watch: Mutex::new(None),
            size_gate: Mutex::new(SizeGate::default()),
            sizes: Mutex::new(HashMap::new()),
        }
    }
}

/// Deliberate fix (not in the contract): while a clipped `Page.captureScreenshot`
/// runs, Chrome's screencast pushes clip-sized frames (50x50, 50x31, ...)
/// whose metadata reports the clip as the device (`deviceWidth: 50`), so
/// the store would serve a tiny crop as "the page". The gate compares each frame's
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
    /// A fresh consumer token.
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
    /// Number of consumers (tokens).
    pub fn client_count(&self) -> usize {
        self.clients.lock().unwrap().len()
    }
    pub(crate) fn no_consumers(&self) -> bool {
        self.clients.lock().unwrap().is_empty()
    }
}

/// Take the window's cursor away while the agent looks, and whether there was
/// one to see.
async fn cover(state: &DaemonState) -> Option<Covered> {
    let instance = state.instance()?;
    Some(instance.cursor()?.cover().await.0)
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
            covered: cover(state).await,
        }
    }
    /// [`screencast_acquire_watched`], and no older frame with the cursor
    /// in it is left to read.
    pub async fn acquire(&self) -> Result<(), ActionError> {
        screencast_acquire_watched(&self.state).await?;
        if self.covered.is_some() {
            if let Some(painted) = painted_at(&self.state).await {
                frame_painted_after(&self.state, painted).await;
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
            on_screencast_frame(&ss, &page, &ev.params);
        }
    })
}

/// Store the frame, then ack it on a detached task.
fn on_screencast_frame(ss: &StreamState, page: &Page, params: &Value) {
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
    if keep {
        ss.frames.push(data.to_string(), meta);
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
    let gone = || ActionError::new("AssertionError", "Root CDP client not initialized");
    let inst = state.instance().filter(|i| i.is_alive()).ok_or_else(gone)?;
    inst.focused_page().await.map_err(browser_exc)
}

/// This tab is `w` x `h` from now on: its frames come in that size.
pub fn tab_sized(state: &DaemonState, page: &Page, w: u32, h: u32) {
    let ss = stream_state(state);
    ss.cast.sizes.lock().unwrap().insert(page.session_id().to_string(), (w, h));
    if ss.cast.target().is_some_and(|t| t.session_id() == page.session_id()) {
        *ss.cast.size_gate.lock().unwrap() = ss.cast.gate_for(state, page);
    }
}

/// Whether this tab was given a size, and with it no scroll bars.
pub fn is_sized(state: &DaemonState, page: &Page) -> bool {
    stream_state(state).cast.sizes.lock().unwrap().contains_key(page.session_id())
}

/// Start the shared cast for the first consumer; a no-op while one runs.
pub async fn screencast_acquire(state: &DaemonState) -> Result<(), ActionError> {
    let ss = stream_state(state);
    let _g = state.locks.screencast.lock().await;
    if ss.cast.target().is_none() {
        let page = focused_session(state).await?;
        *ss.cast.size_gate.lock().unwrap() = ss.cast.gate_for(state, &page);
        ss.cast.set_handler(Some(spawn_frame_handler(ss.clone(), page.clone())));
        page.send("Page.startScreencast", cast_params())
            .await
            .map_err(browser_exc)?;
        *ss.cast.target.lock().unwrap() = Some(page);
    }
    Ok(())
}

/// Stop the cast once no consumer remains. Errors swallowed.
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
/// Only the new `startScreencast` error propagates.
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
    ss.cast.set_handler(Some(spawn_frame_handler(ss.clone(), new.clone())));
    new.send("Page.startScreencast", cast_params())
        .await
        .map_err(browser_exc)?;
    *ss.cast.target.lock().unwrap() = Some(new);
    Ok(())
}

/// [`screencast_acquire`], then [`watch_focus`].
pub async fn screencast_acquire_watched(state: &Arc<DaemonState>) -> Result<(), ActionError> {
    screencast_acquire(state).await?;
    watch_focus(state);
    Ok(())
}

/// Retarget the cast whenever the agent focus moves, whatever moved it.
/// One watcher per browser instance; it ends with the instance's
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
    ss.frames.meta().get("timestamp").and_then(Value::as_f64).is_some_and(|t| t * 1000.0 >= painted)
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

/// Make the latest frame one captured at or after `painted`: the cast is
/// re-armed (Chrome then captures the current picture), else it is captured
/// directly.
async fn frame_painted_after(state: &DaemonState, painted: f64) -> bool {
    let ss = stream_state(state);
    let Some(page) = ss.cast.target() else {
        return false;
    };
    if captured_after(&ss, painted) {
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
