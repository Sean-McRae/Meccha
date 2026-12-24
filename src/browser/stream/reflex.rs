//! The frame-speed perceive->act client (Pyris Part C §10, `pyris_reflex`):
//! [`Stream`] (async) and [`SyncStream`] (blocking) with `run(policy,
//! max_ticks)`, the Meccha tool's persistent per-client stream
//! ([`tool_stream`], Pyris's `pyris_stream`), and [`tool_reflex`], which
//! runs a model-written policy at frame speed and hands back the trace.
//!
//! These clients are in-process: an op goes straight to
//! [`super::ops::handle_request`] with the client id, under the same
//! consumer registration and cast acquire a `/stream` socket makes. The
//! WebSocket path ([`super::ws`]) is the same handler behind a codec.
//!
//! # How a model supplies a policy
//!
//! The policy is **JavaScript**, run in an embedded QuickJS sandbox
//! (`rquickjs`), one call per tick. Why a script and why JavaScript:
//! - A reflex policy is decision logic (which key for this 2048 board,
//!   where the falling piece should go, when the target turned red): a
//!   declarative op list would need conditionals, loops, variables and
//!   state across ticks, i.e. it would become a language anyway, and a worse
//!   one than a real one.
//! - Models write JavaScript fluently, and it is already the language of
//!   the rest of the browser surface (`/js`, `evaluate`, `probe_install`), so
//!   there is nothing new to learn and the same snippets carry over.
//! - The sandbox has no file, network, process or module access: the only
//!   way out is the `s` handle (the 11 stream ops, `act` under the normal
//!   owner rules) plus `sleep_ms`, `now_ms` and `print`. A run is bounded by
//!   `timeout_s` (interrupting even a busy loop), a memory cap, and the
//!   tool call's own cancellation.
//! - It is universal: nothing in it knows a site, a game or a model; Pyris's
//!   Python `policy(s, tick)` maps over one to one.
//!
//! The `policy` source is either a function `(s, tick, mem) => ...` or the
//! body of one (`return` gives the tick result). `mem` is an object that
//! persists across ticks. Returning `null`/`undefined` stops the run
//! (Pyris: "until it returns None").

use super::ops;
use super::screencast::{screencast_acquire_watched, ConsumerGuard};
use super::stream_state;
use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::{Request, Router};
use crate::browser::pyfmt;
use crate::browser::traits::ActionError;
use crate::browser::BrowserInstance;
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::watch;

// ---------------------------------------------------------------------------
// Trace

/// One recorded tick: `{tick, ms (whole tick), result}`.
#[derive(Debug, Clone, PartialEq)]
pub struct TickRecord {
    pub tick: u64,
    pub ms: f64,
    pub result: Value,
}

/// pyris: `Trace`: per-tick timings from `run`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Trace {
    pub ticks: Vec<TickRecord>,
}

impl Trace {
    /// pyris: `Trace.summary()`: `{ticks, median_ms, p90_ms, max_ms, hz}`,
    /// or `{ticks: 0}` when nothing was recorded.
    pub fn summary(&self) -> Value {
        let ms: Vec<f64> = self.ticks.iter().map(|t| t.ms).collect();
        let n = ms.len();
        if n == 0 {
            return json!({"ticks": 0});
        }
        let mut sorted = ms.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let median = if n % 2 == 1 {
            sorted[n / 2]
        } else {
            (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
        };
        let p90 = sorted[if n > 1 { ((n as f64 * 0.9) as usize).saturating_sub(1) } else { 0 }];
        let max = sorted[n - 1];
        let mean = ms.iter().sum::<f64>() / n as f64;
        let hz = if mean > 0.0 {
            json!(pyfmt::py_round(1000.0 / mean, 1))
        } else {
            Value::Null
        };
        json!({
            "ticks": n,
            "median_ms": pyfmt::py_round(median, 1),
            "p90_ms": pyfmt::py_round(p90, 1),
            "max_ms": pyfmt::py_round(max, 1),
            "hz": hz,
        })
    }
}

/// `run(policy, *, max_ticks=None, hz=None, until=None)` options.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RunOpts {
    /// Stop after this many recorded ticks (`None`: until the policy stops).
    pub max_ticks: Option<u64>,
    /// Cap the tick rate (sleep the remainder of `1/hz`); `None`/0: no cap.
    pub hz: Option<f64>,
}

impl RunOpts {
    fn period(&self) -> Duration {
        match self.hz {
            Some(hz) if hz > 0.0 && hz.is_finite() => Duration::from_secs_f64(1.0 / hz),
            _ => Duration::ZERO,
        }
    }
}

// ---------------------------------------------------------------------------
// Stream

/// `Stream.__aenter__`'s refusal (`WSServerHandshakeError`).
pub fn refused(status: u16) -> ActionError {
    ActionError::runtime(format!(
        "/stream refused ({status}): no session? locked? POST /start first, or pass the owning client_id"
    ))
}

/// `_get_stream_ws`'s refusal (the MCP tool's wording).
pub fn tool_refused(status: u16) -> ActionError {
    ActionError::runtime(format!(
        "/stream refused ({status}): no session, or it is locked by another client -- call pyris_start first"
    ))
}

struct Conn {
    n: u64,
    guard: Option<ConsumerGuard>,
    /// Set when the cast could not start: the socket was closed with
    /// `1011 no live session: <Exc>`, so every op fails.
    broken: Option<ActionError>,
    closed: bool,
}

/// pyris: `Stream`: one `/stream` connection, in process. Ops on one
/// stream run strictly one at a time, like one socket's messages.
pub struct Stream {
    state: Arc<DaemonState>,
    client_id: String,
    instance: Option<Arc<BrowserInstance>>,
    conn: tokio::sync::Mutex<Conn>,
}

impl Stream {
    /// pyris: `Stream.__aenter__` against the route's own gate: no session
    /// -> `RuntimeError('/stream refused (400): ...')`. `client_id` is the
    /// `X-Pyris-Client` value (`None`: `anonymous`).
    pub async fn connect(state: Arc<DaemonState>, client_id: Option<&str>) -> Result<Stream, ActionError> {
        if state.instance().is_none() {
            return Err(refused(400));
        }
        Ok(Self::open(state, client_id).await)
    }

    /// [`Stream::connect`] through a router, so its middleware (the owner
    /// lock's 423) and the installed `/stream` handler decide, as for a
    /// real upgrade request; anything but 101 is refused with its status.
    pub async fn connect_via(
        router: &Router,
        state: Arc<DaemonState>,
        client_id: Option<&str>,
    ) -> Result<Stream, ActionError> {
        let status = upgrade_status(router, &state, client_id).await;
        if status != 101 {
            return Err(refused(status));
        }
        Ok(Self::open(state, client_id).await)
    }

    /// `stream_ws` after the upgrade: register a consumer, start the cast,
    /// wait up to 3 s for a first frame.
    async fn open(state: Arc<DaemonState>, client_id: Option<&str>) -> Stream {
        let client_id = match client_id {
            Some(c) if !c.is_empty() => c.to_string(),
            _ => "anonymous".to_string(),
        };
        let instance = state.instance();
        let guard = ConsumerGuard::new(&state);
        let ss = stream_state(&state);
        let (guard, broken) = match screencast_acquire_watched(&state).await {
            Ok(()) => {
                if !ss.frames.has_data() {
                    let seen = ss.frames.id();
                    ss.frames.wait_next(seen, 3.0).await;
                }
                (Some(guard), None)
            }
            Err(e) => {
                guard.release().await;
                let msg = format!("/stream closed (CLOSE): no live session: {}", e.type_name);
                (None, Some(ActionError::new("ConnectionError", msg)))
            }
        };
        Stream {
            state,
            client_id,
            instance,
            conn: tokio::sync::Mutex::new(Conn {
                n: 0,
                guard,
                broken,
                closed: false,
            }),
        }
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// True when the daemon's session is no longer the one this stream
    /// connected to (a /stop -> /start since).
    pub fn session_changed(&self) -> bool {
        match (&self.instance, self.state.instance()) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, &b),
            (None, None) => false,
            _ => true,
        }
    }

    /// pyris: `Stream.__aexit__`: close (deregister and release the cast).
    pub async fn close(&self) {
        let mut c = self.conn.lock().await;
        c.closed = true;
        if let Some(g) = c.guard.take() {
            g.release().await;
        }
    }

    /// pyris: `Stream.op(op, **params)`: one request `{op, id, **params}`,
    /// its reply.
    pub async fn op(&self, op: &str, params: Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
        let mut c = self.conn.lock().await;
        if c.closed {
            return Err(ActionError::new("ConnectionError", "/stream closed (CLOSED): "));
        }
        if let Some(e) = &c.broken {
            return Err(e.clone());
        }
        c.n += 1;
        let mut q = Map::new();
        q.insert("op".into(), json!(op));
        q.insert("id".into(), json!(c.n));
        q.extend(params);
        Ok(ops::handle_request(&self.state, &q, &self.client_id).await)
    }

    /// pyris: `Stream.ping()`: `{ts, frame, age_ms}`.
    pub async fn ping(&self) -> Result<Map<String, Value>, ActionError> {
        self.op("ping", Map::new()).await
    }

    /// pyris: `Stream.frame()`.
    pub async fn frame(&self) -> Result<Map<String, Value>, ActionError> {
        self.op("frame", Map::new()).await
    }

    /// pyris: `Stream.sample(points)`: the reply's `rgb` (KeyError without
    /// one, e.g. before the first frame).
    pub async fn sample(&self, points: &[(f64, f64)]) -> Result<Value, ActionError> {
        let pts: Vec<Value> = points.iter().map(|(x, y)| json!([x, y])).collect();
        let mut p = Map::new();
        p.insert("points".into(), Value::Array(pts));
        let mut r = self.op("sample", p).await?;
        r.remove("rgb").ok_or_else(|| ActionError::new("KeyError", "'rgb'"))
    }

    /// pyris: `Stream.region(x, y, w, h, crop=False)`.
    pub async fn region(&self, x: f64, y: f64, w: f64, h: f64, crop: bool) -> Result<Map<String, Value>, ActionError> {
        let mut p = boxed(x, y, w, h);
        p.insert("crop".into(), json!(crop));
        self.op("region", p).await
    }

    /// pyris: `Stream.motion(x=None, y=None, w=None, h=None, threshold=24,
    /// min_area=2, window_ms=0)`: `opts` overrides the defaults; null box
    /// keys are left out.
    pub async fn motion(&self, opts: Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
        let mut p = Map::new();
        p.insert("threshold".into(), json!(24));
        p.insert("min_area".into(), json!(2));
        p.insert("window_ms".into(), json!(0));
        for (k, v) in opts {
            if matches!(k.as_str(), "x" | "y" | "w" | "h") && v.is_null() {
                continue;
            }
            p.insert(k, v);
        }
        self.op("motion", p).await
    }

    /// pyris: `Stream.wait_change(x, y, w, h, hash=None, timeout=5.0)`.
    pub async fn wait_change(
        &self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        hash: Option<&str>,
        timeout: f64,
    ) -> Result<Map<String, Value>, ActionError> {
        let mut p = boxed(x, y, w, h);
        p.insert("hash".into(), hash.map_or(Value::Null, |s| json!(s)));
        p.insert("timeout".into(), json!(timeout));
        self.op("wait_change", p).await
    }

    /// pyris: `Stream.wait_stable(x, y, w, h, quiet_ms=80, timeout=5.0)`.
    pub async fn wait_stable(
        &self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        quiet_ms: f64,
        timeout: f64,
    ) -> Result<Map<String, Value>, ActionError> {
        let mut p = boxed(x, y, w, h);
        p.insert("quiet_ms".into(), json!(quiet_ms));
        p.insert("timeout".into(), json!(timeout));
        self.op("wait_stable", p).await
    }

    /// pyris: `Stream.act(action, **params)`: the /act-shaped reply;
    /// `RuntimeError('{action} failed: {error}')` when not ok.
    pub async fn act(&self, action: &str, params: Value) -> Result<Map<String, Value>, ActionError> {
        let mut p = Map::new();
        p.insert("action".into(), json!(action));
        p.insert("params".into(), params);
        let r = self.op("act", p).await?;
        act_checked(action, r)
    }

    /// pyris: `Stream.run(policy, *, max_ticks=None, hz=None, until=None)`:
    /// call `policy(stream, tick)` until it returns `None`, `until()` is
    /// true (that tick is not recorded), or `max_ticks`.
    pub async fn run<F>(
        &self,
        mut policy: F,
        opts: RunOpts,
        mut until: Option<&mut (dyn FnMut() -> bool + Send)>,
    ) -> Result<Trace, ActionError>
    where
        F: for<'a> FnMut(&'a Stream, u64) -> BoxFuture<'a, Result<Option<Value>, ActionError>>,
    {
        let mut trace = Trace::default();
        let period = opts.period();
        let mut tick = 0u64;
        while opts.max_ticks.is_none_or(|m| tick < m) {
            let t0 = Instant::now();
            let Some(result) = policy(self, tick).await? else {
                break;
            };
            if until.as_mut().is_some_and(|u| u()) {
                break;
            }
            let elapsed = t0.elapsed();
            trace.ticks.push(TickRecord {
                tick,
                ms: elapsed.as_secs_f64() * 1000.0,
                result,
            });
            if period > elapsed {
                tokio::time::sleep(period - elapsed).await;
            }
            tick += 1;
        }
        Ok(trace)
    }
}

fn boxed(x: f64, y: f64, w: f64, h: f64) -> Map<String, Value> {
    let mut p = Map::new();
    for (k, v) in [("x", x), ("y", y), ("w", w), ("h", h)] {
        p.insert(k.into(), json!(v));
    }
    p
}

fn act_checked(action: &str, r: Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
    if !r.get("ok").is_some_and(pyfmt::truthy) {
        let err = r.get("error").map_or_else(|| "None".to_string(), pyfmt::py_str);
        return Err(ActionError::runtime(format!("{action} failed: {err}")));
    }
    Ok(r)
}

/// The status a `GET /stream` upgrade gets from `router` (middleware, then
/// the handler).
pub async fn upgrade_status(router: &Router, state: &Arc<DaemonState>, client_id: Option<&str>) -> u16 {
    let mut req = Request::get("/stream").with_client(client_id.unwrap_or(""));
    req.websocket = true;
    router.dispatch(state.clone(), req).await.status
}

// ---------------------------------------------------------------------------
// SyncStream

enum SyncConn {
    Idle,
    Open(Arc<Stream>),
    Closed,
}

/// pyris: `SyncStream`: the blocking facade. Every method is a synchronous
/// round trip driven on the daemon's runtime through `handle`; call it from
/// a plain thread or `spawn_blocking`, never from async code. It connects
/// on first use, so `SyncStream::new(..).frame()` works without an explicit
/// [`SyncStream::connect`] (MUST PRESERVE, 2026-10-28).
pub struct SyncStream {
    handle: Handle,
    state: Arc<DaemonState>,
    client_id: Option<String>,
    conn: Mutex<SyncConn>,
}

impl SyncStream {
    /// Bind to the current runtime (call inside one).
    pub fn new(state: Arc<DaemonState>, client_id: Option<&str>) -> Self {
        Self::with_handle(Handle::current(), state, client_id)
    }

    pub fn with_handle(handle: Handle, state: Arc<DaemonState>, client_id: Option<&str>) -> Self {
        SyncStream {
            handle,
            state,
            client_id: client_id.map(str::to_string),
            conn: Mutex::new(SyncConn::Idle),
        }
    }

    /// Wrap an already-open stream.
    pub fn from_stream(handle: Handle, stream: Arc<Stream>) -> Self {
        SyncStream {
            handle,
            state: stream.state.clone(),
            client_id: Some(stream.client_id.clone()),
            conn: Mutex::new(SyncConn::Open(stream)),
        }
    }

    /// pyris: `SyncStream._ensure` / `__enter__`: connect once; a failed
    /// connect leaves it unconnected (the next call tries again).
    pub fn connect(&self) -> Result<Arc<Stream>, ActionError> {
        let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        match &*c {
            SyncConn::Open(s) => Ok(s.clone()),
            SyncConn::Closed => Err(ActionError::runtime("SyncStream is closed; create a new one")),
            SyncConn::Idle => {
                let s = Arc::new(
                    self.handle
                        .block_on(Stream::connect(self.state.clone(), self.client_id.as_deref()))?,
                );
                *c = SyncConn::Open(s.clone());
                Ok(s)
            }
        }
    }

    /// The runtime handle calls are driven on.
    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    fn call<T, F, Fut>(&self, f: F) -> Result<T, ActionError>
    where
        F: FnOnce(Arc<Stream>) -> Fut,
        Fut: Future<Output = Result<T, ActionError>>,
    {
        let s = self.connect()?;
        self.handle.block_on(f(s))
    }

    /// pyris: `SyncStream.close()`: errors swallowed; later calls fail.
    pub fn close(&self) {
        let prev = std::mem::replace(&mut *self.conn.lock().unwrap_or_else(|e| e.into_inner()), SyncConn::Closed);
        if let SyncConn::Open(s) = prev {
            self.handle.block_on(s.close());
        }
    }

    pub fn op(&self, op: &str, params: Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
        self.call(|s| async move { s.op(op, params).await })
    }
    pub fn ping(&self) -> Result<Map<String, Value>, ActionError> {
        self.call(|s| async move { s.ping().await })
    }
    pub fn frame(&self) -> Result<Map<String, Value>, ActionError> {
        self.call(|s| async move { s.frame().await })
    }
    pub fn sample(&self, points: &[(f64, f64)]) -> Result<Value, ActionError> {
        self.call(|s| async move { s.sample(points).await })
    }
    pub fn region(&self, x: f64, y: f64, w: f64, h: f64, crop: bool) -> Result<Map<String, Value>, ActionError> {
        self.call(|s| async move { s.region(x, y, w, h, crop).await })
    }
    pub fn motion(&self, opts: Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
        self.call(|s| async move { s.motion(opts).await })
    }
    pub fn wait_change(
        &self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        hash: Option<&str>,
        timeout: f64,
    ) -> Result<Map<String, Value>, ActionError> {
        self.call(|s| async move { s.wait_change(x, y, w, h, hash, timeout).await })
    }
    pub fn wait_stable(
        &self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        quiet_ms: f64,
        timeout: f64,
    ) -> Result<Map<String, Value>, ActionError> {
        self.call(|s| async move { s.wait_stable(x, y, w, h, quiet_ms, timeout).await })
    }
    pub fn act(&self, action: &str, params: Value) -> Result<Map<String, Value>, ActionError> {
        self.call(|s| async move { s.act(action, params).await })
    }

    /// pyris: `SyncStream.run`: `policy(self, tick)` is a plain function on
    /// the caller's thread.
    pub fn run<F>(&self, mut policy: F, opts: RunOpts, mut until: Option<&mut dyn FnMut() -> bool>) -> Result<Trace, ActionError>
    where
        F: FnMut(&SyncStream, u64) -> Result<Option<Value>, ActionError>,
    {
        let mut trace = Trace::default();
        let period = opts.period();
        let mut tick = 0u64;
        while opts.max_ticks.is_none_or(|m| tick < m) {
            let t0 = Instant::now();
            let Some(result) = policy(self, tick)? else {
                break;
            };
            if until.as_mut().is_some_and(|u| u()) {
                break;
            }
            let elapsed = t0.elapsed();
            trace.ticks.push(TickRecord {
                tick,
                ms: elapsed.as_secs_f64() * 1000.0,
                result,
            });
            if period > elapsed {
                std::thread::sleep(period - elapsed);
            }
            tick += 1;
        }
        Ok(trace)
    }
}

impl Drop for SyncStream {
    fn drop(&mut self) {
        let prev = std::mem::replace(self.conn.get_mut().unwrap_or_else(|e| e.into_inner()), SyncConn::Closed);
        if let SyncConn::Open(s) = prev {
            self.handle.spawn(async move { s.close().await });
        }
    }
}

// ---------------------------------------------------------------------------
// The tool's persistent stream (pyris_stream)

/// Per-client persistent streams for [`tool_stream`] (the MCP shim's
/// `_stream_ws`, one per tool identity).
#[derive(Default)]
pub struct ToolStreams {
    map: tokio::sync::Mutex<HashMap<String, Arc<Stream>>>,
}

impl ToolStreams {
    async fn get(
        &self,
        state: &Arc<DaemonState>,
        router: Option<&Router>,
        client_id: &str,
    ) -> Result<Arc<Stream>, ActionError> {
        let mut map = self.map.lock().await;
        if let Some(s) = map.get(client_id) {
            if !s.session_changed() {
                return Ok(s.clone());
            }
            let old = map.remove(client_id);
            if let Some(old) = old {
                old.close().await;
            }
        }
        let status = match router {
            Some(r) => upgrade_status(r, state, Some(client_id)).await,
            None if state.instance().is_none() => 400,
            None => 101,
        };
        if status != 101 {
            return Err(tool_refused(status));
        }
        let s = Arc::new(Stream::open(state.clone(), Some(client_id)).await);
        map.insert(client_id.to_string(), s.clone());
        Ok(s)
    }

    async fn forget(&self, client_id: &str, s: &Arc<Stream>) {
        let mut map = self.map.lock().await;
        if map.get(client_id).is_some_and(|cur| Arc::ptr_eq(cur, s)) {
            map.remove(client_id);
        }
    }

    /// Close every stream (session teardown, process exit).
    pub async fn close_all(&self) {
        let all: Vec<Arc<Stream>> = self.map.lock().await.drain().map(|(_, s)| s).collect();
        for s in all {
            s.close().await;
        }
    }
}

/// pyris: `pyris_stream(op, params=None)`: one op over this client's
/// persistent stream (opened on first call, reopened after it broke or the
/// session changed). `params` are flattened into the request, so `act`
/// takes `{action, params}`. Concurrent calls are safe and run in order.
/// A `router` routes the open through its middleware (owner lock).
pub async fn tool_stream(
    state: &Arc<DaemonState>,
    router: Option<&Router>,
    client_id: &str,
    op: &str,
    params: Option<Value>,
) -> Result<Value, ActionError> {
    let params = match params {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m,
        Some(other) => {
            return Err(ActionError::new(
                "TypeError",
                format!("'{}' object is not a mapping", super::pyval::type_name(&other)),
            ))
        }
    };
    let ss = stream_state(state);
    let s = ss.tool_streams.get(state, router, client_id).await?;
    match s.op(op, params).await {
        Ok(r) => Ok(Value::Object(r)),
        Err(e) => {
            if e.type_name == "ConnectionError" {
                ss.tool_streams.forget(client_id, &s).await;
                s.close().await;
            }
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// The policy runner (tool_reflex)

/// Most recorded ticks returned in a reflex result (the summary covers all).
pub const TRACE_TAIL: usize = 20;
/// Longest JSON text kept for one tick result / for `mem` in a result.
pub const RESULT_CHARS: usize = 400;
pub const MEM_CHARS: usize = 4000;
/// Log lines kept, and the longest one.
pub const LOG_LINES: usize = 100;
pub const LOG_LINE_CHARS: usize = 500;
/// Default and largest `timeout_s` of one reflex run.
pub const DEFAULT_REFLEX_TIMEOUT_S: f64 = 300.0;
pub const MAX_REFLEX_TIMEOUT_S: f64 = 3600.0;
/// The sandbox's memory cap.
pub const JS_MEMORY_LIMIT: usize = 256 * 1024 * 1024;

/// A reflex run's parameters (the tool's `reflex` action).
#[derive(Debug, Clone, PartialEq)]
pub struct PolicySpec {
    /// JS: a function `(s, tick, mem) => result`, or its body.
    pub policy: String,
    /// JS: a function `(s, tick, result, mem) => bool`, an expression over
    /// those names, or a body; true stops before recording the tick.
    pub until: Option<String>,
    pub opts: RunOpts,
    /// Wall-clock bound for the whole run.
    pub timeout_s: f64,
}

impl PolicySpec {
    /// From the tool's params: `{policy, until?, max_ticks?, hz?, timeout_s?}`.
    pub fn from_params(p: &Map<String, Value>) -> Result<Self, ActionError> {
        let policy = match p.get("policy") {
            Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
            _ => {
                return Err(ActionError::value(
                    "policy (a JS function (s, tick, mem) => result, or its body) is required",
                ))
            }
        };
        let until = match p.get("until") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.trim().is_empty() => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(v) => {
                return Err(ActionError::value(format!(
                    "until must be a JS source string, not {}",
                    super::pyval::type_name(v)
                )))
            }
        };
        let num = |k: &str| -> Result<Option<f64>, ActionError> {
            match p.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => super::pyval::float_of(v).map(Some),
            }
        };
        let max_ticks = num("max_ticks")?.map(|m| m.max(0.0) as u64);
        let hz = num("hz")?.filter(|h| *h > 0.0);
        let timeout_s = num("timeout_s")?
            .unwrap_or(DEFAULT_REFLEX_TIMEOUT_S)
            .clamp(0.05, MAX_REFLEX_TIMEOUT_S);
        Ok(PolicySpec {
            policy,
            until,
            opts: RunOpts { max_ticks, hz },
            timeout_s,
        })
    }
}

/// How a reflex run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// The policy returned null/undefined (Pyris: returned None).
    ReturnedNull,
    Until,
    MaxTicks,
    Error,
    Timeout,
    Cancelled,
}

impl Stopped {
    pub fn as_str(self) -> &'static str {
        match self {
            Stopped::ReturnedNull => "returned null",
            Stopped::Until => "until",
            Stopped::MaxTicks => "max_ticks",
            Stopped::Error => "error",
            Stopped::Timeout => "timeout",
            Stopped::Cancelled => "cancelled",
        }
    }
}

/// What [`run_policy`] produced.
#[derive(Debug, Clone)]
pub struct ReflexOutcome {
    pub trace: Trace,
    pub stopped: Stopped,
    pub error: Option<String>,
    pub mem: Value,
    pub log: Vec<String>,
    pub log_dropped: usize,
}

impl ReflexOutcome {
    /// The tool result: `{ok, stopped, summary, trace (last 20), trace_omitted?,
    /// mem, log?, log_dropped?, error?}`.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("ok".into(), json!(self.stopped != Stopped::Error));
        out.insert("stopped".into(), json!(self.stopped.as_str()));
        out.insert("summary".into(), self.trace.summary());
        let n = self.trace.ticks.len();
        let tail: Vec<Value> = self.trace.ticks[n.saturating_sub(TRACE_TAIL)..]
            .iter()
            .map(|t| json!({"tick": t.tick, "ms": pyfmt::py_round(t.ms, 1), "result": clip_json(&t.result, RESULT_CHARS)}))
            .collect();
        out.insert("trace".into(), Value::Array(tail));
        if n > TRACE_TAIL {
            out.insert("trace_omitted".into(), json!(n - TRACE_TAIL));
        }
        out.insert("mem".into(), clip_json(&self.mem, MEM_CHARS));
        if !self.log.is_empty() {
            out.insert("log".into(), json!(self.log));
        }
        if self.log_dropped > 0 {
            out.insert("log_dropped".into(), json!(self.log_dropped));
        }
        if let Some(e) = &self.error {
            out.insert("error".into(), json!(e));
        }
        Value::Object(out)
    }
}

/// A value whose JSON is longer than `max` chars becomes a preview string.
fn clip_json(v: &Value, max: usize) -> Value {
    let s = v.to_string();
    let n = s.chars().count();
    if n <= max {
        return v.clone();
    }
    let head: String = s.chars().take(max).collect();
    json!(format!("{head}... ({n} chars of JSON)"))
}

/// Sets the run's cancel flag when the tool call goes away.
struct CancelOnDrop {
    flag: Arc<AtomicBool>,
    tx: watch::Sender<bool>,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::SeqCst);
        let _ = self.tx.send(true);
    }
}

/// The tool's `reflex` action: open a stream for `client_id` (through
/// `router` when given, as a `/stream` upgrade would be), run the policy,
/// close the stream, return [`ReflexOutcome::to_json`]. Dropping the
/// returned future cancels the run.
pub async fn tool_reflex(
    state: &Arc<DaemonState>,
    router: Option<&Router>,
    client_id: &str,
    params: &Map<String, Value>,
) -> Value {
    let spec = match PolicySpec::from_params(params) {
        Ok(s) => s,
        Err(e) => return json!({"ok": false, "error": e.to_string()}),
    };
    let stream = match router {
        Some(r) => Stream::connect_via(r, state.clone(), Some(client_id)).await,
        None => Stream::connect(state.clone(), Some(client_id)).await,
    };
    let stream = match stream {
        Ok(s) => Arc::new(s),
        Err(e) => return json!({"ok": false, "error": e.to_string()}),
    };
    let flag = Arc::new(AtomicBool::new(false));
    let (tx, rx) = watch::channel(false);
    let _cancel = CancelOnDrop { flag: flag.clone(), tx };
    let handle = Handle::current();
    let s2 = stream.clone();
    let job = tokio::task::spawn_blocking(move || run_policy(handle, s2, &spec, flag, rx));
    let out = match job.await {
        Ok(o) => o.to_json(),
        Err(e) => json!({"ok": false, "error": format!("RuntimeError: reflex runner failed: {e}")}),
    };
    stream.close().await;
    out
}

/// Host side of the sandbox: ops, sleeps and logs, bounded by the run's
/// deadline and cancellation.
struct Bridge {
    handle: Handle,
    stream: Arc<Stream>,
    deadline: tokio::time::Instant,
    timeout_s: f64,
    cancel: watch::Receiver<bool>,
    t0: Instant,
    log: Mutex<Vec<String>>,
    log_dropped: AtomicUsize,
}

impl Bridge {
    fn block<T>(&self, fut: impl Future<Output = T>) -> Result<T, ActionError> {
        let mut rx = self.cancel.clone();
        let deadline = self.deadline;
        let timeout_s = self.timeout_s;
        self.handle.block_on(async move {
            tokio::select! {
                biased;
                _ = rx.wait_for(|c| *c) => Err(ActionError::new("CancelledError", "the reflex run was cancelled")),
                _ = tokio::time::sleep_until(deadline) => Err(ActionError::new(
                    "TimeoutError",
                    format!("the reflex run reached timeout_s={}", pyfmt::py_float_str(timeout_s)),
                )),
                r = fut => Ok(r),
            }
        })
    }

    fn err_json(e: &ActionError) -> String {
        json!({"__pyris_error": e.type_name, "message": e.message}).to_string()
    }

    fn op_json(&self, name: &str, params: &str) -> String {
        let params = match serde_json::from_str::<Value>(params) {
            Ok(Value::Object(m)) => m,
            Ok(other) => {
                return Self::err_json(&ActionError::new(
                    "TypeError",
                    format!("op params must be an object, not {}", super::pyval::type_name(&other)),
                ))
            }
            Err(e) => return Self::err_json(&ActionError::value(e.to_string())),
        };
        match self.block(self.stream.op(name, params)) {
            Ok(Ok(r)) => Value::Object(r).to_string(),
            Ok(Err(e)) | Err(e) => Self::err_json(&e),
        }
    }

    fn sleep_json(&self, ms: f64) -> String {
        if !ms.is_finite() || ms <= 0.0 {
            return "null".into();
        }
        match self.block(tokio::time::sleep(Duration::from_secs_f64(ms / 1000.0))) {
            Ok(()) => "null".into(),
            Err(e) => Self::err_json(&e),
        }
    }

    fn push_log(&self, line: String) {
        let mut log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        if log.len() >= LOG_LINES {
            self.log_dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let n = line.chars().count();
        log.push(if n > LOG_LINE_CHARS {
            let head: String = line.chars().take(LOG_LINE_CHARS).collect();
            format!("{head}... ({n} chars)")
        } else {
            line
        });
    }
}

/// The sandbox prelude: the `s` handle (Pyris's Stream methods and
/// defaults; box params positional or as objects), `sleep_ms`, `now_ms`,
/// `print`/`console.*`, and the tick driver. Natives are taken private.
const PRELUDE_JS: &str = r#"(function (g) {
  'use strict';
  const nativeOp = g.__pyris_op, nativeLog = g.__pyris_log, nativeSleep = g.__pyris_sleep, nativeNow = g.__pyris_now;
  delete g.__pyris_op; delete g.__pyris_log; delete g.__pyris_sleep; delete g.__pyris_now;
  function fail(name, message) { const e = new Error(message); e.name = name; return e; }
  function host(text) {
    const r = JSON.parse(text);
    if (r !== null && typeof r === 'object' && typeof r.__pyris_error === 'string') throw fail(r.__pyris_error, r.message);
    return r;
  }
  function op(name, params) {
    return host(nativeOp(String(name), JSON.stringify(params === undefined || params === null ? {} : params)));
  }
  function isObj(a) { return a !== null && typeof a === 'object' && !Array.isArray(a); }
  function args(fn, list, names) {
    const out = {}, taken = new Set();
    for (const a of list) {
      if (isObj(a)) { for (const k of Object.keys(a)) { out[k] = a[k]; taken.add(k); } continue; }
      const k = names.find(n => !taken.has(n));
      if (k === undefined) throw fail('TypeError', fn + '() takes at most ' + names.length + ' arguments (' + names.join(', ') + ')');
      taken.add(k);
      if (a !== undefined) out[k] = a;
    }
    return out;
  }
  function defaults(o, d) { for (const k of Object.keys(d)) if (!(k in o)) o[k] = d[k]; return o; }
  function str(v) { return v === undefined || v === null ? 'None' : (typeof v === 'string' ? v : JSON.stringify(v)); }
  const s = Object.freeze({
    op: (name, params) => op(name, params),
    ping: () => op('ping'),
    frame: () => op('frame'),
    sample(points) {
      const r = op('sample', {points: Array.from(points, p => Array.from(p))});
      if (!('rgb' in r)) throw fail('KeyError', "'rgb' (reply: " + JSON.stringify(r) + ')');
      return r.rgb;
    },
    region(...a) { return op('region', defaults(args('region', a, ['x', 'y', 'w', 'h', 'crop']), {crop: false})); },
    motion(...a) {
      const o = args('motion', a, ['x', 'y', 'w', 'h', 'threshold', 'min_area', 'window_ms']);
      for (const k of ['x', 'y', 'w', 'h']) if (o[k] === null || o[k] === undefined) delete o[k];
      return op('motion', defaults(o, {threshold: 24, min_area: 2, window_ms: 0}));
    },
    wait_change(...a) {
      return op('wait_change', defaults(args('wait_change', a, ['x', 'y', 'w', 'h', 'hash', 'timeout']), {hash: null, timeout: 5.0}));
    },
    wait_stable(...a) {
      return op('wait_stable', defaults(args('wait_stable', a, ['x', 'y', 'w', 'h', 'quiet_ms', 'timeout']), {quiet_ms: 80, timeout: 5.0}));
    },
    act(action, params) {
      const r = op('act', {action: action, params: params === undefined || params === null ? {} : params});
      if (!r.ok) throw fail('RuntimeError', action + ' failed: ' + str(r.error));
      return r;
    },
  });
  function fmt(v) {
    if (typeof v === 'string') return v;
    try { const j = JSON.stringify(v); return j === undefined ? String(v) : j; } catch (e) { return String(v); }
  }
  const print = (...a) => { nativeLog(a.map(fmt).join(' ')); };
  g.s = s;
  g.print = print;
  g.console = Object.freeze({log: print, info: print, warn: print, error: print, debug: print});
  g.sleep_ms = (ms) => { host(nativeSleep(Number(ms))); };
  g.now_ms = () => nativeNow();
  function describe(e) {
    if (e instanceof Error) {
      let t = e.name + ': ' + e.message;
      if (e.stack) t += '\n' + String(e.stack).trimEnd();
      return t;
    }
    return 'thrown: ' + fmt(e);
  }
  let policy = null, until = null;
  const mem = {};
  g.__pyris_setup = (p, u) => { policy = p; until = u; };
  g.__pyris_mem = () => { try { return JSON.stringify(mem); } catch (e) { return JSON.stringify(String(e)); } };
  g.__pyris_tick = (tick) => {
    let r;
    try {
      r = policy(s, tick, mem);
      if (r === undefined || r === null) return '{"stop":"returned null"}';
      if (until !== null && until(s, tick, r, mem)) return '{"stop":"until"}';
    } catch (e) {
      return JSON.stringify({error: describe(e)});
    }
    let j;
    try { j = JSON.stringify(r); } catch (e) { j = undefined; }
    if (j === undefined) j = JSON.stringify(String(r));
    return '{"result":' + j + '}';
  };
})(globalThis);
"#;

fn js_options(filename: &str) -> rquickjs::context::EvalOptions {
    let mut o = rquickjs::context::EvalOptions::default();
    o.strict = false;
    o.filename = Some(filename.to_string());
    o
}

fn js_error(ctx: &rquickjs::Ctx<'_>, e: rquickjs::Error) -> String {
    use rquickjs::CaughtError;
    match CaughtError::from_error(ctx, e) {
        CaughtError::Exception(ex) => {
            let name: String = ex.get::<_, Option<String>>("name").ok().flatten().unwrap_or_else(|| "Error".into());
            let mut t = format!("{name}: {}", ex.message().unwrap_or_default());
            if let Some(st) = ex.stack().filter(|s| !s.trim().is_empty()) {
                t.push('\n');
                t.push_str(st.trim_end());
            }
            t
        }
        other => other.to_string().trim_end().to_string(),
    }
}

/// True when `src` is, as a whole, an expression that evaluates to a
/// function. Checked in a throwaway context with no host functions, so an
/// expression that is not a function has no effect on the run.
fn is_function_source(rt: &rquickjs::Runtime, src: &str) -> bool {
    let Ok(ctx) = rquickjs::Context::full(rt) else {
        return false;
    };
    ctx.with(|ctx| {
        ctx.eval_with_options::<rquickjs::Value, _>(format!("(\n{src}\n)"), js_options("check"))
            .map(|v| v.is_function())
            .unwrap_or(false)
    })
}

/// Run `spec` against `stream` on this (blocking) thread: the Rust side of
/// Pyris's `SyncStream.run` with a JS policy. Never panics on script
/// errors: they end the run with [`Stopped::Error`].
pub fn run_policy(
    handle: Handle,
    stream: Arc<Stream>,
    spec: &PolicySpec,
    cancel_flag: Arc<AtomicBool>,
    cancel: watch::Receiver<bool>,
) -> ReflexOutcome {
    let started = Instant::now();
    let wall = Duration::from_secs_f64(spec.timeout_s);
    let bridge = Arc::new(Bridge {
        deadline: tokio::time::Instant::now() + wall,
        handle,
        stream,
        timeout_s: spec.timeout_s,
        cancel,
        t0: started,
        log: Mutex::new(Vec::new()),
        log_dropped: AtomicUsize::new(0),
    });
    let mut out = ReflexOutcome {
        trace: Trace::default(),
        stopped: Stopped::Error,
        error: None,
        mem: json!({}),
        log: Vec::new(),
        log_dropped: 0,
    };
    let fail = |out: &mut ReflexOutcome, msg: String| {
        out.stopped = Stopped::Error;
        out.error = Some(msg);
    };
    let rt = match rquickjs::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            fail(&mut out, format!("RuntimeError: could not start the JS sandbox: {e}"));
            return out;
        }
    };
    rt.set_memory_limit(JS_MEMORY_LIMIT);
    {
        let flag = cancel_flag.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            flag.load(Ordering::Relaxed) || started.elapsed() >= wall
        })));
    }
    let policy_is_fn = is_function_source(&rt, &spec.policy);
    let until_is_fn = spec.until.as_deref().is_some_and(|u| is_function_source(&rt, u));
    let ctx = match rquickjs::Context::full(&rt) {
        Ok(c) => c,
        Err(e) => {
            fail(&mut out, format!("RuntimeError: could not start the JS sandbox: {e}"));
            return out;
        }
    };
    let ended = |out: &mut ReflexOutcome, msg: String| {
        if cancel_flag.load(Ordering::Relaxed) {
            out.stopped = Stopped::Cancelled;
        } else if started.elapsed() >= wall {
            out.stopped = Stopped::Timeout;
        } else {
            out.stopped = Stopped::Error;
        }
        out.error = Some(msg);
    };
    ctx.with(|ctx| {
        let setup = (|| -> Result<rquickjs::Function<'_>, String> {
            let g = ctx.globals();
            let b = bridge.clone();
            let set = |name: &str, r: rquickjs::Result<()>| r.map_err(|e| format!("RuntimeError: sandbox setup ({name}): {e}"));
            set(
                "op",
                g.set(
                    "__pyris_op",
                    rquickjs::prelude::Func::from(move |name: String, params: String| b.op_json(&name, &params)),
                ),
            )?;
            let b = bridge.clone();
            set(
                "log",
                g.set("__pyris_log", rquickjs::prelude::Func::from(move |line: String| b.push_log(line))),
            )?;
            let b = bridge.clone();
            set(
                "sleep",
                g.set("__pyris_sleep", rquickjs::prelude::Func::from(move |ms: f64| b.sleep_json(ms))),
            )?;
            let b = bridge.clone();
            set(
                "now",
                g.set(
                    "__pyris_now",
                    rquickjs::prelude::Func::from(move || b.t0.elapsed().as_secs_f64() * 1000.0),
                ),
            )?;
            ctx.eval_with_options::<(), _>(PRELUDE_JS, js_options("prelude"))
                .map_err(|e| js_error(&ctx, e))?;
            let policy_src = if policy_is_fn {
                format!("(\n{}\n)", spec.policy)
            } else {
                format!("(function (s, tick, mem) {{\n{}\n}})", spec.policy)
            };
            let policy: rquickjs::Value = ctx
                .eval_with_options(policy_src, js_options("policy"))
                .map_err(|e| format!("policy: {}", js_error(&ctx, e)))?;
            let until: rquickjs::Value = match &spec.until {
                None => rquickjs::Value::new_null(ctx.clone()),
                Some(u) if until_is_fn => ctx
                    .eval_with_options(format!("(\n{u}\n)"), js_options("until"))
                    .map_err(|e| format!("until: {}", js_error(&ctx, e)))?,
                Some(u) => {
                    let expr = format!("(function (s, tick, result, mem) {{ return (\n{u}\n); }})");
                    match ctx.eval_with_options(expr, js_options("until")) {
                        Ok(v) => v,
                        Err(_) => ctx
                            .eval_with_options(
                                format!("(function (s, tick, result, mem) {{\n{u}\n}})"),
                                js_options("until"),
                            )
                            .map_err(|e| format!("until: {}", js_error(&ctx, e)))?,
                    }
                }
            };
            let setup_fn: rquickjs::Function = g.get("__pyris_setup").map_err(|e| js_error(&ctx, e))?;
            setup_fn
                .call::<_, ()>((policy, until))
                .map_err(|e| js_error(&ctx, e))?;
            g.get::<_, rquickjs::Function>("__pyris_tick").map_err(|e| js_error(&ctx, e))
        })();
        let tick_fn = match setup {
            Ok(f) => f,
            Err(msg) => {
                ended(&mut out, msg);
                return;
            }
        };
        let period = spec.opts.period();
        let mut tick = 0u64;
        loop {
            if spec.opts.max_ticks.is_some_and(|m| tick >= m) {
                out.stopped = Stopped::MaxTicks;
                break;
            }
            if cancel_flag.load(Ordering::Relaxed) {
                out.stopped = Stopped::Cancelled;
                break;
            }
            if started.elapsed() >= wall {
                out.stopped = Stopped::Timeout;
                break;
            }
            let t0 = Instant::now();
            let reply = match tick_fn.call::<_, String>((tick as f64,)) {
                Ok(r) => r,
                Err(e) => {
                    let msg = js_error(&ctx, e);
                    ended(&mut out, msg);
                    break;
                }
            };
            let reply: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
            if let Some(stop) = reply.get("stop").and_then(Value::as_str) {
                out.stopped = if stop == "until" { Stopped::Until } else { Stopped::ReturnedNull };
                break;
            }
            if let Some(err) = reply.get("error").and_then(Value::as_str) {
                ended(&mut out, err.to_string());
                break;
            }
            let result = reply.get("result").cloned().unwrap_or(Value::Null);
            let elapsed = t0.elapsed();
            out.trace.ticks.push(TickRecord {
                tick,
                ms: elapsed.as_secs_f64() * 1000.0,
                result,
            });
            if period > elapsed {
                if let Err(e) = bridge.block(tokio::time::sleep(period - elapsed)) {
                    out.stopped = if e.type_name == "CancelledError" {
                        Stopped::Cancelled
                    } else {
                        Stopped::Timeout
                    };
                    break;
                }
            }
            tick += 1;
        }
    });
    // Read `mem` under a fresh one-second budget: the run's own interrupt
    // may already have fired.
    let grace = Instant::now();
    rt.set_interrupt_handler(Some(Box::new(move || grace.elapsed() >= Duration::from_secs(1))));
    ctx.with(|ctx| {
        if let Ok(f) = ctx.globals().get::<_, rquickjs::Function>("__pyris_mem") {
            if let Ok(Some(text)) = f.call::<_, Option<String>>(()) {
                out.mem = serde_json::from_str(&text).unwrap_or(Value::Null);
            }
        }
    });
    let log = std::mem::take(&mut *bridge.log.lock().unwrap_or_else(|e| e.into_inner()));
    out.log = log;
    out.log_dropped = bridge.log_dropped.load(Ordering::Relaxed);
    out
}

// ---------------------------------------------------------------------------
// Docs

/// Tool action names WP7 maps onto [`tool_stream`] and [`tool_reflex`].
pub const TOOL_STREAM_ACTION: &str = "stream";
pub const TOOL_REFLEX_ACTION: &str = "reflex";

/// /start's `stream_client` for this port: the same role as Pyris's Python
/// recipe (how to run a frame-speed loop), pointing at the in-process
/// runner instead of a Python client.
pub fn stream_client_text(client_id: &str) -> String {
    format!(
        "no client to install: use the Browser tool's '{TOOL_REFLEX_ACTION}' action, which runs your policy in-process at frame speed as client_id='{client_id}': {{policy: \"<JS (s, tick, mem) => result, or its body>\", max_ticks: N, hz?, until?, timeout_s?: 300}}. s.frame() -> {{frame, age_ms, w, h}}; s.sample([[x, y], ...]) -> [[r, g, b], ...] at viewport px; s.region(x, y, w, h) -> {{hash, mean}}; s.motion({{window_ms: 250}}) -> {{regions: [{{x, y, w, h, area}}], scrolling}} = what moved in the last 250ms (the player, a falling piece, an enemy; no pixel calibration); s.wait_change(x, y, w, h, {{timeout: 1.0}}) -> {{changed, ...}}; s.wait_stable(x, y, w, h); s.act('key_press', {{key: 'arrowleft'}}) -> same as POST /act; the run calls the policy once per tick until it returns null (or until/max_ticks/timeout_s), keeping mem across ticks, and returns the trace; no s.close() needed. One op at a time: the '{TOOL_STREAM_ACTION}' action {{op, params}}."
    )
}

/// The `reflex` action's description.
pub const REFLEX_DOC: &str = "Run a perceive->act policy at frame speed (~20ms ticks) for time-sensitive work only (a canvas game, a reaction test, a live widget): the loop runs in-process against the screencast, so a tick costs milliseconds instead of a model round trip.\n\nparams: policy (JS, required): a function (s, tick, mem) => result, or its body using s/tick/mem and `return`. Called once per tick; the run stops when it returns null/undefined, when `until` is true, at max_ticks, or at timeout_s (default 300, max 3600). mem is an object kept across ticks. until (JS, optional): a function (s, tick, result, mem) => bool, or an expression/body over those names; checked after each tick (a true tick is not recorded). hz (optional) caps the tick rate.\n\ns (viewport CSS px, the space mouse actions use): s.ping(); s.frame() -> {frame, ts, age_ms, w, h, scale}; s.sample([[x, y], ...]) -> [[r, g, b], ...]; s.region(x, y, w, h, crop?) -> {hash, mean, box}; s.motion({x?, y?, w?, h?, threshold?: 24, min_area?: 2, window_ms?: 0}) -> {regions: [{x, y, w, h, area}], changed_fraction, scrolling}; s.wait_change(x, y, w, h, hash?, timeout?: 5) -> {changed, hash, elapsed_ms}; s.wait_stable(x, y, w, h, quiet_ms?: 80, timeout?: 5) -> {stable, hash, frames, elapsed_ms}; s.act(action, params) -> the /act reply (throws RuntimeError when not ok; same actions and owner lock as act); s.op(name, params) for any stream op (probe_install/probe_read/probe_stop too). Box arguments may be positional or objects: s.wait_change(board, {hash: h, timeout: 0.5}). Also sleep_ms(ms), now_ms(), print(...)/console.log(...) (returned as log).\n\nThe sandbox has no file, network or module access. Returns {ok, stopped: 'returned null'|'until'|'max_ticks'|'timeout'|'cancelled'|'error', summary: {ticks, median_ms, p90_ms, max_ms, hz}, trace: the last 20 {tick, ms, result}, mem, log, error (with a JS stack) when the policy threw}.";

/// pyris: the `pyris_stream` MCP tool description (verbatim), for the
/// tool's `stream` action.
pub const PYRIS_STREAM_DOC: &str = "Low-latency perceive/act, for genuinely time-sensitive work ONLY (a
canvas game, a live-updating widget, anything frame-rate sensitive) --
pyris_act/pyris_state/pyris_screenshot remain the right default for
everything else. One persistent WebSocket for this whole MCP session
(opened on first call), instead of a full HTTP /act + /shot round trip
per step: confirmed live as the fix for a real gap -- an MCP-only
driving agent restricted to pyris_act/pyris_js measured a ~1.5-2.5s
perceive->act loop (polling pyris_js's getImageData) against a reflex
game needing ~1.2-1.5s reactions, with this exact fast path sitting
unreachable because using it meant writing and running Python via Bash.

op is one of: ping (no params -> {ts,frame,age_ms}: round trip + the latest
pushed frame's own stamp, the cheapest liveness/latency check -- no frame
payload), frame (current pushed frame: {w,h,scale,frame,hash}),
sample (params={points:[[x,y],...]} viewport px -> {rgb:[[r,g,b],...]}),
region (params={x,y,w,h,crop?} -> the frame's hash/dims, optionally the
cropped pixels), motion (params={x?,y?,w?,h?,threshold?,min_area?,
window_ms?} -> what changed since the previous frame: regions largest-
first, changed_fraction, scrolling), wait_change (params={x,y,w,h,
hash?,timeout?} -> blocks until that region's hash differs from `hash`
or a prior sample, or timeout), wait_stable (params={x,y,w,h,quiet_ms?,
timeout?} -> blocks until that region stops changing for quiet_ms),
act (params={action,params} -- the SAME {action,params} shape pyris_act
takes; dispatches through the real /act path and returns its result,
just over this socket instead of a new HTTP request). Params are passed
through verbatim -- see .claude/commands/browse.md's /stream section
for exact per-op shapes; this is a thin relay onto that existing
channel, not a new one.

Concurrent pyris_stream calls are safe (this tool demultiplexes replies
by id so two calls in flight at once never crash each other) -- but the
daemon itself reads one /stream connection's messages SEQUENTIALLY, so
a long-blocking op (wait_change/wait_stable with a real timeout) sent
first will delay the daemon even READING a second op sent on this SAME
shared connection while the first is still pending, not race it. If you
need a long wait_change running while you ALSO act through the normal
path, use pyris_act for that second call instead of a second
pyris_stream call -- it's a separate HTTP connection, unaffected.";

#[cfg(test)]
impl Stream {
    /// A stream with no cast behind it: ops answer from frames the test
    /// pushes into the store.
    fn detached(state: Arc<DaemonState>, client_id: &str) -> Stream {
        Stream {
            state,
            client_id: client_id.to_string(),
            instance: None,
            conn: tokio::sync::Mutex::new(Conn {
                n: 0,
                guard: None,
                broken: None,
                closed: false,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::traits::FakeDispatch;
    use crate::browser::LaunchConfig;
    use base64::Engine as _;
    use image::{Rgb, RgbImage};

    fn state() -> Arc<DaemonState> {
        let dir = tempfile::tempdir().unwrap().into_path();
        DaemonState::for_config(LaunchConfig {
            data_dir: dir,
            ..LaunchConfig::default()
        })
    }

    fn push(state: &DaemonState, rgb: [u8; 3]) {
        let img = RgbImage::from_pixel(64, 40, Rgb(rgb));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut buf, image::ImageFormat::Jpeg)
            .unwrap();
        stream_state(state).frames.push(
            base64::engine::general_purpose::STANDARD.encode(buf.into_inner()),
            json!({"deviceWidth": 64}),
        );
    }

    fn spec(policy: &str) -> PolicySpec {
        PolicySpec {
            policy: policy.into(),
            until: None,
            opts: RunOpts::default(),
            timeout_s: 20.0,
        }
    }

    /// One tick only.
    fn once(policy: &str) -> PolicySpec {
        let mut s = spec(policy);
        s.opts.max_ticks = Some(1);
        s
    }

    async fn run(st: &Arc<DaemonState>, spec: PolicySpec) -> ReflexOutcome {
        let stream = Arc::new(Stream::detached(st.clone(), "anonymous"));
        let (_tx, rx) = watch::channel(false);
        let handle = Handle::current();
        tokio::task::spawn_blocking(move || run_policy(handle, stream, &spec, Arc::new(AtomicBool::new(false)), rx))
            .await
            .unwrap()
    }

    #[test]
    fn summary_matches_python_statistics() {
        let t = |ms: &[f64]| Trace {
            ticks: ms
                .iter()
                .enumerate()
                .map(|(i, m)| TickRecord {
                    tick: i as u64,
                    ms: *m,
                    result: json!(1),
                })
                .collect(),
        };
        assert_eq!(t(&[]).summary(), json!({"ticks": 0}));
        assert_eq!(
            t(&[40.0, 10.0, 30.0, 20.0]).summary(),
            json!({"ticks": 4, "median_ms": 25.0, "p90_ms": 30.0, "max_ms": 40.0, "hz": 40.0})
        );
        assert_eq!(
            t(&[5.04]).summary(),
            json!({"ticks": 1, "median_ms": 5.0, "p90_ms": 5.0, "max_ms": 5.0, "hz": 198.4})
        );
        let ten: Vec<f64> = (1..=10).map(f64::from).collect();
        assert_eq!(t(&ten).summary()["p90_ms"], json!(9.0), "sorted[int(10*0.9)-1]");
    }

    #[test]
    fn spec_parsing_and_defaults() {
        let p = |v: Value| PolicySpec::from_params(v.as_object().unwrap());
        assert_eq!(
            p(json!({})).unwrap_err().to_string(),
            "ValueError: policy (a JS function (s, tick, mem) => result, or its body) is required"
        );
        let s = p(json!({"policy": "return 1", "max_ticks": 5, "hz": 30, "until": " "})).unwrap();
        assert_eq!(s.opts, RunOpts { max_ticks: Some(5), hz: Some(30.0) });
        assert_eq!((s.until, s.timeout_s), (None, DEFAULT_REFLEX_TIMEOUT_S));
        assert!(p(json!({"policy": "x", "timeout_s": "abc"})).is_err());
    }

    #[test]
    fn stream_client_names_the_runner_and_the_client() {
        let t = stream_client_text("me-1");
        for needle in ["'reflex'", "client_id='me-1'", "s.frame()", "s.sample(", "s.region(", "s.wait_change(", "s.act("] {
            assert!(t.contains(needle), "{needle}");
        }
        assert!(PYRIS_STREAM_DOC.starts_with("Low-latency perceive/act"));
        assert!(PYRIS_STREAM_DOC.ends_with("it's a separate HTTP connection, unaffected."));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn body_policy_keeps_mem_logs_and_stops_on_null() {
        let st = state();
        push(&st, [250, 0, 0]);
        let out = run(
            &st,
            spec(
                "mem.n = (mem.n || 0) + 1;\n\
                 if (tick === 3) return null;\n\
                 const px = s.sample([[1, 1]])[0];\n\
                 print('tick', tick, {px});\n\
                 return {tick, red: px[0] > 200, frame: s.frame().frame};",
            ),
        )
        .await;
        assert_eq!(out.stopped, Stopped::ReturnedNull, "{out:?}");
        assert_eq!(out.trace.ticks.len(), 3);
        assert_eq!(out.trace.ticks[2].result, json!({"tick": 2, "red": true, "frame": 1}));
        assert_eq!(out.mem, json!({"n": 4}));
        assert_eq!(out.log.len(), 3);
        assert!(out.log[0].starts_with("tick 0 {\"px\":["), "{:?}", out.log);
        let j = out.to_json();
        assert_eq!(j["ok"], json!(true));
        assert_eq!(j["stopped"], json!("returned null"));
        assert_eq!(j["summary"]["ticks"], json!(3));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn function_policies_until_and_max_ticks() {
        let st = state();
        push(&st, [0, 0, 250]);
        let out = run(&st, spec("(s, tick) => tick < 2 ? tick * 10 : null")).await;
        assert_eq!(out.stopped, Stopped::ReturnedNull);
        let got: Vec<Value> = out.trace.ticks.iter().map(|t| t.result.clone()).collect();
        assert_eq!(got, vec![json!(0), json!(10)]);
        let mut sp = spec("function (s, tick, mem) { mem.last = tick; return 'ok'; }");
        sp.until = Some("tick >= 2".into());
        let out = run(&st, sp).await;
        assert_eq!((out.stopped, out.trace.ticks.len()), (Stopped::Until, 2), "the until tick is not recorded");
        assert_eq!(out.mem, json!({"last": 2}));
        let mut sp = spec("return s.region(0, 0, 8, 8).hash");
        sp.until = Some("if (result.length !== 16) throw new Error('bad'); return false;".into());
        sp.opts.max_ticks = Some(4);
        let out = run(&st, sp).await;
        assert_eq!((out.stopped, out.trace.ticks.len()), (Stopped::MaxTicks, 4), "{out:?}");
        let mut sp = spec("return 1");
        sp.until = Some("(s, tick, result) => result === 1 && tick === 1".into());
        sp.opts.hz = Some(50.0);
        let t0 = Instant::now();
        let out = run(&st, sp).await;
        assert_eq!(out.trace.ticks.len(), 1);
        assert!(t0.elapsed() >= Duration::from_millis(15), "hz paces ticks");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn errors_timeouts_and_act_failures() {
        let st = state();
        push(&st, [10, 10, 10]);
        let out = run(&st, spec("if (tick === 1) throw new TypeError('boom ' + tick); return tick;")).await;
        assert_eq!(out.stopped, Stopped::Error);
        assert_eq!(out.trace.ticks.len(), 1);
        let e = out.error.clone().unwrap();
        assert!(e.starts_with("TypeError: boom 1\n"), "{e}");
        assert!(e.contains("policy"), "stack names the policy source: {e}");
        assert_eq!(out.to_json()["ok"], json!(false));

        let out = run(&st, spec("return (")).await;
        assert_eq!(out.stopped, Stopped::Error);
        assert!(out.error.unwrap().starts_with("policy: SyntaxError"), "compile errors say so");

        let mut sp = spec("while (true) {}");
        sp.timeout_s = 0.3;
        let t0 = Instant::now();
        let out = run(&st, sp).await;
        assert_eq!(out.stopped, Stopped::Timeout, "{out:?}");
        assert!(t0.elapsed() < Duration::from_secs(60));

        let mut sp = spec("sleep_ms(60000); return 1;");
        sp.timeout_s = 0.3;
        let out = run(&st, sp).await;
        assert_eq!(out.stopped, Stopped::Timeout, "a blocking host call ends at the deadline too: {out:?}");

        let fake = Arc::new(FakeDispatch {
            reply: Some((200, json!({"ok": false, "error": "nope"}))),
            ..Default::default()
        });
        super::super::set_dispatch(&st, fake.clone());
        let out = run(
            &st,
            once(
                "try { s.act('click', {index: 3}); } catch (e) { return e.name + ': ' + e.message; }\n\
                 return 'unreachable';",
            ),
        )
        .await;
        assert_eq!(out.trace.ticks[0].result, json!("RuntimeError: click failed: nope"));
        assert_eq!(fake.calls.lock().unwrap()[0].1, json!({"index": 3}));
        let out = run(&st, once("return s.op('nope').error")).await;
        assert_eq!(out.trace.ticks[0].result, json!("unknown op 'nope'"));
        let out = run(&st, once("const r = s.wait_change({x: 0, y: 0, w: 4, h: 4}, 'ffff', 0.05); return [r.changed, r.hash, r.elapsed_ms < 1000];")).await;
        // Pyris's quirk: a given hash is the baseline, not compared with
        // the current frame, so nothing pushed means unchanged.
        assert_eq!(out.trace.ticks[0].result, json!([false, "ffff", true]), "positional hash/timeout after a box object");
        let out = run(&st, spec("s.region(1, 2, 3, 4, false, 6)")).await;
        assert!(out.error.unwrap().starts_with("TypeError: region() takes at most 5 arguments"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_flag_stops_a_run() {
        let st = state();
        push(&st, [10, 10, 10]);
        let stream = Arc::new(Stream::detached(st.clone(), "anonymous"));
        let (tx, rx) = watch::channel(false);
        let flag = Arc::new(AtomicBool::new(false));
        let handle = Handle::current();
        let f2 = flag.clone();
        let job = tokio::task::spawn_blocking(move || run_policy(handle, stream, &spec("sleep_ms(50); return 1;"), f2, rx));
        tokio::time::sleep(Duration::from_millis(200)).await;
        flag.store(true, Ordering::SeqCst);
        tx.send(true).unwrap();
        let out = tokio::time::timeout(Duration::from_secs(5), job).await.unwrap().unwrap();
        assert_eq!(out.stopped, Stopped::Cancelled, "{out:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rust_stream_and_sync_stream_run_like_pyris() {
        let st = state();
        push(&st, [200, 0, 0]);
        let s = Stream::detached(st.clone(), "anonymous");
        let trace = s
            .run(
                |s, tick| {
                    Box::pin(async move {
                        if tick == 3 {
                            return Ok(None);
                        }
                        let rgb = s.sample(&[(1.0, 1.0)]).await?;
                        Ok(Some(rgb))
                    })
                },
                RunOpts::default(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(trace.ticks.len(), 3);
        let mut n = 0;
        let mut until = || {
            n += 1;
            n > 1
        };
        let trace = s
            .run(|_, _| Box::pin(async { Ok(Some(json!(1))) }), RunOpts { max_ticks: Some(9), hz: None }, Some(&mut until))
            .await
            .unwrap();
        assert_eq!(trace.ticks.len(), 1);
        assert!(Stream::connect(st.clone(), None).await.is_err_and(|e| e.message.starts_with("/stream refused (400)")));

        let handle = Handle::current();
        let st2 = st.clone();
        let (frames, after_close, refused) = tokio::task::spawn_blocking(move || {
            let ss = SyncStream::from_stream(handle.clone(), Arc::new(Stream::detached(st2.clone(), "anonymous")));
            let tr = ss
                .run(
                    |s, tick| Ok((tick < 2).then(|| Value::Object(s.frame().unwrap()))),
                    RunOpts::default(),
                    None,
                )
                .unwrap();
            ss.close();
            let after = ss.ping().unwrap_err();
            let lazy = SyncStream::with_handle(handle, st2, None);
            (tr.ticks.len(), after, lazy.frame().unwrap_err())
        })
        .await
        .unwrap();
        assert_eq!(frames, 2);
        assert_eq!(after_close.to_string(), "RuntimeError: SyncStream is closed; create a new one");
        assert!(refused.to_string().starts_with("RuntimeError: /stream refused (400)"), "{refused}");
    }
}
