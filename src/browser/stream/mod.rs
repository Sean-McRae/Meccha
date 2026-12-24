//! Screencast, stream, reflex.
//!
//! - [`frames`]: the pushed-frame store and pixel helpers; [`StreamFrames`]
//!   implements [`FrameSource`] for the input package (`wait_for_visual_change`, key hold)
//!   and the capture package (`/shot`, the `screenshot` action).
//! - [`screencast`]: the one shared CDP screencast (acquire / release /
//!   retarget / teardown, frame acks, the shot-cast idle timer, freshness).
//! - [`ops`], [`motion`], [`probe`]: the 11 `/stream` ops.
//! - [`ws`]: `/screencast` and `/stream` over WebSocket for the loopback
//!   listener, plus the route handlers ([`install`]).
//! - [`reflex`]: the frame-speed client (`Stream`, `SyncStream`, `run`), the
//!   persistent tool stream (`stream`) and the policy runner a model
//!   drives through the Meccha tool.
//!
//! # Wiring (for the control package)
//!
//! - Routes: `stream::install(&mut router)` (GET /screencast, GET /stream).
//!   The handler answers 400 `{"error": "no session"}` without a session,
//!   aiohttp's 400 text for a non-upgrade GET, and `101` (empty body) to
//!   approve an upgrade; the listener then writes the handshake
//!   ([`ws::handshake_response`]) and runs [`ws::serve_stream`] or
//!   [`ws::serve_screencast`] on the socket.
//! - `/act`: call [`screencast::screencast_retarget`] after every dispatch
//!   (errors swallowed). `/start` (after killing a prior session) and `/stop`
//!   (first thing, under the session lock): [`screencast::teardown_screencast`].
//! - The `act` op dispatches through [`set_dispatch`] (the control package's
//!   `ActDispatch`); [`set_stealth_scope`] lets the input package's stealth timer measure
//!   the intentional delay of a `/stream` act for the latency log.
//! - `FrameSource` for actions: [`frame_source`].
//! - The tool: [`reflex::tool_stream`] (`stream`, described by
//!   [`reflex::MECCHA_BROWSER_STREAM_DOC`]) and [`reflex::tool_reflex`] (run a JS
//!   policy at frame speed, described by [`reflex::REFLEX_DOC`]), under the
//!   action names [`reflex::TOOL_STREAM_ACTION`] / [`reflex::TOOL_REFLEX_ACTION`].
//!   Pass the router so opening a stream goes through the owner lock.
//! - `/start`'s `stream_client`: [`reflex::stream_client_text`]`(owner)`;
//!   `stream_ops`: [`ops::STREAM_OPS`].
//! - The cast follows the agent focus by itself ([`screencast::watch_focus`],
//!   started with the cast); the `/act` retarget call stays for parity.

pub mod frames;
pub mod motion;
pub mod ops;
pub mod probe;
pub mod pyval;
pub mod reflex;
pub mod screencast;
pub mod ws;

use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::Router;
use crate::browser::traits::{ActDispatch, Frame, FrameSource};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::sync::{Arc, Mutex};

pub use frames::{FrameStore, Snap};
pub use screencast::{
    ensure_fresh_frame, frame_capture, frame_wait_change, screencast_acquire, screencast_acquire_watched, screencast_release,
    screencast_retarget, teardown_screencast,
};

/// Wraps one `/stream` act dispatch in the stealth timer's scope and
/// reports the intentional delay it accumulated, in seconds.
pub type StealthScope =
    Arc<dyn Fn(BoxFuture<'static, (u16, Value)>) -> BoxFuture<'static, ((u16, Value), f64)> + Send + Sync>;

/// Settings read from the environment once (the contract reads them at import).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamConfig {
    /// `FRAME_STALE_MS` (`MECCHA_BROWSER_FRAME_STALE_MS`, default 500).
    pub frame_stale_ms: f64,
    /// `SHOT_CAST_IDLE_S` (`MECCHA_BROWSER_SHOT_CAST_IDLE_S`, default 20).
    pub shot_cast_idle_s: f64,
}

impl StreamConfig {
    pub fn from_env() -> Self {
        fn env_f64(name: &str, default: f64) -> f64 {
            std::env::var(name)
                .ok()
                .and_then(|v| crate::browser::pyfmt::py_float(&Value::String(v)))
                .unwrap_or(default)
        }
        StreamConfig {
            frame_stale_ms: env_f64("MECCHA_BROWSER_FRAME_STALE_MS", 500.0),
            shot_cast_idle_s: env_f64("MECCHA_BROWSER_SHOT_CAST_IDLE_S", 20.0),
        }
    }
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self::from_env()
    }
}

#[derive(Default, Clone)]
struct Hooks {
    dispatch: Option<Arc<dyn ActDispatch>>,
    stealth: Option<StealthScope>,
}

/// The stream package's part of the daemon state (`DaemonState::ext`).
#[derive(Default)]
pub struct StreamState {
    /// `_LATEST_FRAME`, `_FRAME_RING`, `_FRAME_EVENT`.
    pub frames: FrameStore,
    /// `_SCREENCAST_CDP`, `_SCREENCAST_CLIENTS`, `_STREAM_CLIENTS`, `_SHOT_CAST`.
    pub cast: screencast::Cast,
    config: Mutex<StreamConfig>,
    hooks: Mutex<Hooks>,
    /// The tool's persistent `/stream` connections (`stream`).
    pub(crate) tool_streams: reflex::ToolStreams,
}

impl StreamState {
    pub fn config(&self) -> StreamConfig {
        *self.config.lock().unwrap()
    }
    /// Override the env-derived settings (tests).
    pub fn set_config(&self, c: StreamConfig) {
        *self.config.lock().unwrap() = c;
    }
    pub fn dispatch(&self) -> Option<Arc<dyn ActDispatch>> {
        self.hooks.lock().unwrap().dispatch.clone()
    }
    pub fn stealth_scope(&self) -> Option<StealthScope> {
        self.hooks.lock().unwrap().stealth.clone()
    }
}

/// The stream package's state for a daemon.
pub fn stream_state(state: &DaemonState) -> Arc<StreamState> {
    state.ext::<StreamState>()
}

/// Route `act` ops (and the reflex `act`) through `_dispatch_single`.
pub fn set_dispatch(state: &DaemonState, d: Arc<dyn ActDispatch>) {
    stream_state(state).hooks.lock().unwrap().dispatch = Some(d);
}

/// Measure stealth delay for `/stream` acts (default: none, 0 ms).
pub fn set_stealth_scope(state: &DaemonState, s: StealthScope) {
    stream_state(state).hooks.lock().unwrap().stealth = Some(s);
}

/// Install the `/screencast` and `/stream` route handlers.
pub fn install(router: &mut Router) {
    ws::install(router);
}

/// The [`FrameSource`] over this daemon's frame store and screencast.
pub fn frame_source(state: &Arc<DaemonState>) -> Arc<dyn FrameSource> {
    Arc::new(StreamFrames { state: state.clone() })
}

/// [`FrameSource`] for the actions (`make_tools(frame_capture=...,
/// frame_interval=..., frame_wait=...)` in the contract).
#[derive(Clone)]
pub struct StreamFrames {
    state: Arc<DaemonState>,
}

impl StreamFrames {
    pub fn new(state: Arc<DaemonState>) -> Self {
        StreamFrames { state }
    }
}

impl FrameSource for StreamFrames {
    fn ensure_fresh_frame(&self, max_age_ms: Option<f64>) -> BoxFuture<'_, ()> {
        Box::pin(screencast::ensure_fresh_frame(&self.state, max_age_ms))
    }
    fn latest(&self) -> Option<Frame> {
        stream_state(&self.state).frames.frame()
    }
    fn prev(&self, window_ms: f64) -> Option<Frame> {
        stream_state(&self.state).frames.prev_frame(window_ms)
    }
    fn frame_capture(&self) -> BoxFuture<'_, Option<(Vec<u8>, Value)>> {
        Box::pin(screencast::frame_capture(&self.state))
    }
    fn frame_interval_s(&self) -> Option<f64> {
        stream_state(&self.state).frames.interval_s()
    }
    fn frame_wait_change(
        &self,
        cx: f64,
        cy: f64,
        w: f64,
        h: f64,
        timeout_s: f64,
        threshold: f64,
    ) -> BoxFuture<'_, Option<Value>> {
        Box::pin(screencast::frame_wait_change(&self.state, cx, cy, w, h, timeout_s, threshold))
    }
}
