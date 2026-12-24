//! WP6 Network and observability (spec Part C §1.8, §6-§8b; Part F
//! §3.2-§3.8), plus the session wiring shared with `pages` (Part C §4, F §3.4).
//!
//! | Pyris / browser-use | Rust |
//! |---|---|
//! | `HarRecordingWatchdog` | [`har::HarRecorder`] |
//! | `apis`, `_flush_har`, `_har_entries`, `_is_failed_api` | [`apis`] |
//! | `DownloadsWatchdog`, `downloads`, the upload allowlist | [`downloads`] |
//! | `_on_console_api_called`, `_on_exception_thrown`, `console_log` | [`console`] |
//! | `fetch` | [`fetch`] |
//! | `SecurityWatchdog` | [`security`] |
//! | `PermissionsWatchdog` | [`permissions`] |
//! | `bounded_read` (local copy until WP7 lands) | [`bounded_read`] |
//!
//! # Wiring (for WP7)
//!
//! - Routes: [`register`] installs every WP6 route (`/apis /downloads
//!   /console /fetch` and `pages`' `/js /tabs /frames /focus`), each wrapped
//!   in this module's [`bounded_read`]; [`register_with`] takes WP7's own
//!   wrapper instead. The handlers return [`ReadResult`]: `Err` is a Python
//!   exception escaping the handler, which `bounded_read` turns into its 500
//!   body (with `browser_dead` when [`PyException::browser_dead`]).
//! - `/start`: after the browser is up (Pyris: after `session.start()`,
//!   `ensure_foreground` and the init script), call [`on_session_start`]
//!   with `S['har']`. It reproduces what browser-use's watchdogs do at
//!   connect (downloads setup, security and about:blank checks of the
//!   initial tabs, the permission grant, HAR recording) and then Pyris's
//!   console capture (`S['console_log'].clear()`, `Runtime.enable`).
//! - `/stop` (and a `/start` that replaces a session): call
//!   [`on_session_stop`] *before* killing the browser (browser-use's
//!   `BrowserStopEvent`: the HAR is written, the about:blank watchdog stops
//!   reopening tabs).
//! - `/state` (and anything else that builds browser-use's browser state):
//!   call [`on_browser_state_request`] (browser-use's DownloadsWatchdog turns
//!   every state request into a `NavigationCompleteEvent` for the focused
//!   tab: the PDF auto-download check and the security bounce).
//! - A tab the engine itself opens (`navigate` with `new_tab`, `switch` with
//!   no tab left, focus recovery): call [`on_tab_created`] (browser-use's
//!   `TabCreatedEvent`, which only the engine dispatches; popups the page
//!   opens never get one).
//! - `navigate` (WP2), after the load and before it returns: call
//!   [`on_navigation_complete`] with the requested URL (browser-use awaits
//!   its `NavigationCompleteEvent`: PDF auto-download, security bounce).
//! - `/tabs` builds the browser state first, as Pyris does: WP1/WP7 install
//!   their state build with [`set_state_hook`].
//! - Provenance: the tool layer may [`set_provenance_hook`]; every WP6 read
//!   that returns web-derived content reports where it came from. The hook
//!   only observes; it never changes a response.

pub mod apis;
pub mod console;
pub mod downloads;
pub mod fetch;
pub mod har;
pub mod permissions;
pub mod security;

use super::cdp::CdpError;
use super::daemon_state::DaemonState;
use super::dispatch::{self, Handler, Request, Response, Route, Router};
use super::error::BrowserError;
use super::pages;
use super::pyfmt;
use super::session::{BrowserEvent, BrowserInstance};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::task::JoinHandle;

/// Pyris `DEFAULT_READ_TIMEOUT` (`PYRIS_READ_TIMEOUT`, default 25 s).
pub const DEFAULT_READ_TIMEOUT: f64 = 25.0;

// ---------------------------------------------------------------------------
// Python exceptions

/// A Python exception escaping a handler, as Pyris reports it
/// (`f'{type(e).__name__}: {e}'`). `browser_dead` marks the errors Pyris's
/// `_dead_browser_note` recognises (the browser behind the session is gone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyException {
    /// `ValueError`, `RuntimeError`, `KeyError`, `TimeoutError`, ...
    pub type_name: String,
    /// `str(e)`.
    pub message: String,
    pub browser_dead: bool,
}

impl PyException {
    pub fn new(type_name: impl Into<String>, message: impl Into<String>) -> Self {
        PyException {
            type_name: type_name.into(),
            message: message.into(),
            browser_dead: false,
        }
    }
    pub fn value_error(message: impl Into<String>) -> Self {
        Self::new("ValueError", message)
    }
    pub fn runtime_error(message: impl Into<String>) -> Self {
        Self::new("RuntimeError", message)
    }
    /// `KeyError(key)`: `str()` is the key's repr.
    pub fn key_error(key: &str) -> Self {
        Self::new("KeyError", pyfmt::py_repr_str(key))
    }
    /// `f'{type(e).__name__}: {e}'`.
    pub fn describe(&self) -> String {
        format!("{}: {}", self.type_name, self.message)
    }
}

impl std::fmt::Display for PyException {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PyException {}

impl From<CdpError> for PyException {
    fn from(e: CdpError) -> Self {
        match e {
            // cdp_use: `future.set_exception(RuntimeError(data["error"]))`, so
            // `str(e)` is the repr of Chrome's error object.
            CdpError::Protocol {
                code,
                message,
                data,
                ..
            } => {
                let mut obj = serde_json::Map::new();
                obj.insert("code".into(), json!(code));
                obj.insert("message".into(), Value::String(message));
                if let Some(d) = data {
                    obj.insert("data".into(), *d);
                }
                Self::runtime_error(pyfmt::py_repr(&Value::Object(obj)))
            }
            // browser-use `TimeoutWrappedCDPClient`.
            CdpError::Timeout { method, timeout } => Self::new(
                "TimeoutError",
                format!(
                    "CDP method {} did not respond within {}s. The browser may be unresponsive \
                     (silent WebSocket — container crashed or proxy lost upstream).",
                    pyfmt::py_repr_str(&method),
                    fmt_0f(timeout.as_secs_f64())
                ),
            ),
            CdpError::Closed(reason) => PyException {
                type_name: "ConnectionError".into(),
                message: reason,
                browser_dead: true,
            },
        }
    }
}

impl From<BrowserError> for PyException {
    fn from(e: BrowserError) -> Self {
        let dead = e.is_browser_dead();
        let mut out = match e {
            BrowserError::Cdp(c) => return c.into(),
            BrowserError::BrowserDead(r) => Self::new("ConnectionError", r),
            BrowserError::TargetGone { target_id, reason } => Self::value_error(format!(
                "Target {target_id} has detached - no active sessions ({reason})"
            )),
            BrowserError::Timeout(m) => Self::new("TimeoutError", m),
            BrowserError::Io(m) => Self::new("OSError", m),
            other => Self::runtime_error(other.to_string()),
        };
        out.browser_dead = dead;
        out
    }
}

impl From<std::io::Error> for PyException {
    fn from(e: std::io::Error) -> Self {
        let name = match e.kind() {
            std::io::ErrorKind::NotFound => "FileNotFoundError",
            std::io::ErrorKind::PermissionDenied => "PermissionError",
            _ => "OSError",
        };
        Self::new(name, e.to_string())
    }
}

/// Python's `f'{t:.0f}'` (half to even on the exact value, `inf`, `nan`).
pub fn fmt_0f(t: f64) -> String {
    if t.is_nan() {
        "nan".into()
    } else if t.is_infinite() {
        if t > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        }
    } else {
        format!("{t:.0}")
    }
}

// ---------------------------------------------------------------------------
// Handlers and routes

/// What a WP6 route handler returns: its response, or the exception
/// `bounded_read` turns into a 500.
pub type ReadResult = Result<Response, PyException>;

/// A WP6 route handler before `bounded_read`.
pub type ReadHandler =
    Arc<dyn Fn(Arc<DaemonState>, Request) -> BoxFuture<'static, ReadResult> + Send + Sync>;

/// Wrap a plain async fn as a [`ReadHandler`].
pub fn read_handler<F, Fut>(f: F) -> ReadHandler
where
    F: Fn(Arc<DaemonState>, Request) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ReadResult> + Send + 'static,
{
    Arc::new(move |st, req| Box::pin(f(st, req)))
}

/// Every WP6 route, in router order, with its handler.
pub fn routes() -> Vec<(&'static str, &'static str, ReadHandler)> {
    vec![
        ("GET", "/apis", read_handler(apis::apis)),
        ("GET", "/downloads", read_handler(downloads::downloads)),
        ("GET", "/console", read_handler(console::console_log)),
        ("POST", "/js", read_handler(pages::js::js)),
        ("GET", "/tabs", read_handler(pages::tabs::tabs)),
        ("GET", "/frames", read_handler(pages::frames::frames)),
        ("GET", "/focus", read_handler(pages::focus::focus)),
        ("GET", "/fetch", read_handler(fetch::fetch)),
    ]
}

/// Install every WP6 route, wrapped in [`bounded_read`].
pub fn register(router: &mut Router) {
    register_with(router, bounded_read);
}

/// Install every WP6 route, wrapped by `wrap` (WP7's `bounded_read`).
pub fn register_with(router: &mut Router, wrap: impl Fn(&'static Route, ReadHandler) -> Handler) {
    for (method, path, h) in routes() {
        let route = Router::route(method, path).expect("WP6 routes are in the Pyris route table");
        router.set(method, path, wrap(route, h));
    }
}

/// pyris: `_dead_browser_note`'s text.
pub const DEAD_BROWSER_NOTE: &str = "the browser behind this session is gone (Chrome exited or its CDP socket \
     closed and reconnection failed): no action or read can succeed until the session is recreated -- \
     POST /stop, then POST /start, then navigate again (page state is lost).";

/// pyris: `_best_effort_stop_loading` (direct CDP, each step bounded to 5 s).
///
/// TODO(merge): WP7's `control::bounded` owns this; this copy keeps WP6's
/// routes complete until it lands.
pub async fn best_effort_stop_loading(state: &DaemonState) {
    let Some(inst) = state.instance() else { return };
    let five = Duration::from_secs(5);
    let Ok(Ok(page)) = tokio::time::timeout(five, inst.focused_page()).await else {
        return;
    };
    let _ = page
        .send_timeout("Page.stopLoading", Value::Null, five)
        .await;
    let _ = page
        .send_timeout("Runtime.terminateExecution", Value::Null, five)
        .await;
}

/// The bound a `?timeout=` asks for (Pyris: `float(query timeout)`, default
/// 25 on a parse error).
pub fn read_timeout(req: &Request) -> f64 {
    req.query_get("timeout")
        .and_then(|v| pyfmt::py_float(&Value::String(v.to_string())))
        .unwrap_or(DEFAULT_READ_TIMEOUT)
}

/// The 504 body of a bounded read that ran out.
pub fn timeout_response(method: &str, path: &str, t: f64) -> Response {
    Response::json(
        504,
        json!({"ok": false, "error": "timeout",
               "message": format!(
                   "{method} {path} exceeded {}s — the browser was likely blocked by an in-flight navigation \
                    to an unresponsive page, or by the page's own script hogging its JS thread (heavy \
                    ad/tracking JS). A stop_loading was issued automatically to recover the session; retry \
                    now. If the page is just genuinely heavy, recovery can still take real wall-clock time \
                    (its script has to actually finish or yield) — keep retrying rather than assuming one \
                    retry must succeed. Pass ?timeout=N if the page is merely slow.",
                   fmt_0f(t))}),
    )
}

/// The 500 body of a bounded read whose handler raised. Sets
/// `S['browser_dead']` when the error means the browser is gone.
pub fn exception_response(
    state: &DaemonState,
    method: &str,
    path: &str,
    e: &PyException,
) -> Response {
    let error = e.describe();
    let mut body = json!({
        "ok": false, "error": error,
        "message": format!("{method} {path} failed: {error}. A stop_loading was issued automatically in case \
                            the browser session was left in a bad state; retry now."),
    });
    if e.browser_dead {
        state.session.lock().unwrap().browser_dead = true;
        body["browser_dead"] = Value::Bool(true);
        body["message"] = Value::String(format!("{method} {path} failed: {DEAD_BROWSER_NOTE}"));
    }
    Response::json(500, body)
}

/// pyris: `bounded_read(handler)`: `?timeout=` (default 25 s), a 504 after
/// it with a stop_loading issued, a JSON 500 for an exception.
///
/// TODO(merge): WP7's `control::bounded` owns the real one (it also writes
/// the latency log); pass it to [`register_with`] once it lands.
pub fn bounded_read(route: &'static Route, h: ReadHandler) -> Handler {
    let _ = route;
    dispatch::handler(move |st: Arc<DaemonState>, req: Request| {
        let h = h.clone();
        async move {
            let t = read_timeout(&req);
            let method = req.method.clone();
            let path = req.path.clone();
            let fut = h(st.clone(), req);
            // asyncio.wait_for: `t <= 0` times out before the handler runs;
            // NaN fires at the handler's first suspension; inf (or a bound
            // too large to represent) never does.
            let outcome = if t <= 0.0 {
                drop(fut);
                Err(())
            } else if t.is_nan() {
                tokio::time::timeout(Duration::ZERO, fut)
                    .await
                    .map_err(|_| ())
            } else {
                match Duration::try_from_secs_f64(t) {
                    Ok(d) => tokio::time::timeout(d, fut).await.map_err(|_| ()),
                    Err(_) => Ok(fut.await),
                }
            };
            match outcome {
                Ok(Ok(resp)) => resp,
                Ok(Err(e)) => {
                    best_effort_stop_loading(&st).await;
                    exception_response(&st, &method, &path, &e)
                }
                Err(_) => {
                    best_effort_stop_loading(&st).await;
                    timeout_response(&method, &path, t)
                }
            }
        }
    })
}

/// Pyris's `{"error": "no session"}` 400.
pub fn no_session() -> Response {
    Response::json(400, json!({"error": "no session"}))
}

// ---------------------------------------------------------------------------
// Provenance

/// Web-derived content a WP6 read returned, for Meccha's security layer to
/// mark as untrusted. Informational only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    /// `"GET /fetch"`, `"POST /js"`, ...
    pub endpoint: &'static str,
    /// Where the content came from: URLs (file paths for downloads), most
    /// specific first. May be empty when the page has no URL yet.
    pub sources: Vec<String>,
}

/// Set by the tool layer; called synchronously, so keep it cheap.
pub type ProvenanceHook = Arc<dyn Fn(&Provenance) + Send + Sync>;

/// Install (or clear) the provenance hook.
pub fn set_provenance_hook(state: &DaemonState, hook: Option<ProvenanceHook>) {
    *state.ext::<NetState>().provenance.lock().unwrap() = hook;
}

/// Report web-derived content to the hook, if one is set.
pub fn report_provenance(state: &DaemonState, endpoint: &'static str, sources: Vec<String>) {
    let hook = state.ext::<NetState>().provenance.lock().unwrap().clone();
    if let Some(hook) = hook {
        let mut sources = sources;
        sources.dedup();
        hook(&Provenance { endpoint, sources });
    }
}

/// The focused tab's URL from the registry (browser-use
/// `get_current_page_url`), `""` when unknown.
pub fn focused_url(inst: &BrowserInstance) -> String {
    inst.focused_target()
        .and_then(|id| inst.registry().get(&id))
        .map(|t| t.url)
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Per-session state

/// Builds the whole browser state (browser-use `get_browser_state_summary`:
/// DOM, selector map, tabs). Installed by WP1/WP7; it must call
/// [`on_browser_state_request`] itself, as browser-use's state build fires
/// the downloads watchdog.
pub type StateHook =
    Arc<dyn Fn(Arc<DaemonState>) -> BoxFuture<'static, Result<(), PyException>> + Send + Sync>;

/// Install (or clear) the state hook `/tabs` runs before listing tabs.
pub fn set_state_hook(state: &DaemonState, hook: Option<StateHook>) {
    *state.ext::<NetState>().state_hook.lock().unwrap() = hook;
}

/// What Pyris's `/tabs` does before reading the tabs: the full state build
/// when a hook is installed, else WP6's part of it.
pub async fn build_browser_state(state: &Arc<DaemonState>) -> Result<(), PyException> {
    let hook = state.ext::<NetState>().state_hook.lock().unwrap().clone();
    match hook {
        Some(h) => h(state.clone()).await,
        None => {
            // The state build needs the focused tab: a dead browser fails
            // here, as browser-use's does.
            if let Some(inst) = state.instance() {
                pages::focused_session(&inst).await?;
            }
            on_browser_state_request(state).await;
            Ok(())
        }
    }
}

/// WP6's own state (`DaemonState::ext::<NetState>()`).
#[derive(Default)]
pub struct NetState {
    provenance: Mutex<Option<ProvenanceHook>>,
    state_hook: Mutex<Option<StateHook>>,
    session: Mutex<Option<Arc<SessionNet>>>,
}

impl NetState {
    /// The live session's WP6 state, if [`on_session_start`] ran.
    pub fn session(&self) -> Option<Arc<SessionNet>> {
        self.session.lock().unwrap().clone()
    }
}

/// What browser-use's watchdogs keep per `BrowserSession`.
pub struct SessionNet {
    instance: Weak<BrowserInstance>,
    /// `HarRecordingWatchdog`, when the session records a HAR.
    har: OnceLock<Arc<har::HarRecorder>>,
    /// `DownloadsWatchdog` (+ the session's `downloaded_files`).
    pub downloads: Arc<downloads::DownloadsWatchdog>,
    /// browser-use `SessionManager._targets` order of page targets.
    pub tabs: pages::tabs::TabOrder,
    /// `str(browser_session.id)[-4:]` (the about:blank title label).
    pub label: String,
    /// AboutBlankWatchdog `_stopping`.
    stopping: AtomicBool,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl SessionNet {
    pub fn instance(&self) -> Option<Arc<BrowserInstance>> {
        self.instance.upgrade()
    }
    /// The session's HAR recorder (browser-use `_har_recording_watchdog`).
    pub fn har(&self) -> Option<&Arc<har::HarRecorder>> {
        self.har.get()
    }
    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }
    fn add_task(&self, t: JoinHandle<()>) {
        self.tasks.lock().unwrap().push(t);
    }
}

impl Drop for SessionNet {
    fn drop(&mut self) {
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }
}

/// The live session's WP6 state.
pub fn session_net(state: &DaemonState) -> Option<Arc<SessionNet>> {
    state.ext::<NetState>().session()
}

/// Everything browser-use's watchdogs and Pyris's /start do for a new
/// session (see the module docs). Best-effort throughout: nothing here
/// fails /start. `har` is `S['har']` (`None`/empty: no HAR recording).
pub async fn on_session_start(
    state: &Arc<DaemonState>,
    instance: &Arc<BrowserInstance>,
    har: Option<&str>,
) {
    // A previous session that was not stopped is stopped now (Pyris kills
    // the prior session before launching, which writes its HAR).
    on_session_stop(state).await;
    let label = {
        let id = uuid::Uuid::new_v4().simple().to_string();
        id[id.len() - 4..].to_string()
    };
    let downloads = Arc::new(downloads::DownloadsWatchdog::new(instance.downloads_dir()));
    // DownloadsWatchdog.on_BrowserLaunchEvent.
    downloads.on_browser_launch();
    let net = Arc::new(SessionNet {
        instance: Arc::downgrade(instance),
        har: OnceLock::new(),
        downloads: downloads.clone(),
        tabs: pages::tabs::TabOrder::default(),
        label,
        stopping: AtomicBool::new(false),
        tasks: Mutex::new(Vec::new()),
    });
    net.tabs.seed(instance);
    // Lifecycle listener first, so nothing created from here on is missed.
    net.add_task(tokio::spawn(watch_browser_events(
        Arc::downgrade(state),
        Arc::downgrade(&net),
        instance.events(),
    )));
    *state.ext::<NetState>().session.lock().unwrap() = Some(net.clone());

    // connect(): one TabCreatedEvent per initial tab, handled (bubus FIFO)
    // before BrowserConnectedEvent.
    let initial: Vec<(String, String)> = net
        .tabs
        .ids()
        .into_iter()
        .filter_map(|id| instance.registry().get(&id).map(|t| (t.target_id, t.url)))
        .collect();
    for (target_id, url) in initial {
        on_tab_created(state, &target_id, &url).await;
    }

    // BrowserConnectedEvent: PermissionsWatchdog (already sent by the WP0
    // launch sequence, see `permissions`), then HarRecordingWatchdog.
    let recorder = match har.filter(|h| !h.is_empty()) {
        Some(path) => Some(har::HarRecorder::start(instance, path).await),
        None => None,
    };
    if !recorder.as_ref().is_some_and(|r| r.is_enabled()) {
        // cdp_use keeps one callback per CDP method: an enabled HAR watchdog
        // registers Network.responseReceived after the downloads watchdog
        // and replaces its network sniffing. Without one, sniffing is live.
        downloads.enable_network_sniffing(instance);
    }
    if let Some(r) = recorder {
        let _ = net.har.set(r);
    }

    // Pyris /start: passive console capture on the focused tab.
    if let Some(task) = console::install(state, instance).await {
        net.add_task(task);
    }
}

/// browser-use `BrowserStopEvent` for WP6: write the HAR, stop reopening
/// tabs, end the listeners. Idempotent.
pub async fn on_session_stop(state: &Arc<DaemonState>) {
    let net = state.ext::<NetState>().session.lock().unwrap().take();
    if let Some(net) = net {
        net.stopping.store(true, Ordering::SeqCst);
        if let Some(h) = net.har() {
            // `on_BrowserStopEvent`: only an enabled recorder writes.
            if h.is_enabled() {
                if let Err(e) = h.write_har() {
                    log::warn!("browser: Failed to write HAR: {e}");
                }
            }
            h.stop();
        }
        net.downloads.stop();
        for t in net.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }
}

/// browser-use `TabCreatedEvent` (only for tabs the engine opens): the
/// downloads, security and about:blank watchdogs, in their bus order.
pub async fn on_tab_created(state: &Arc<DaemonState>, target_id: &str, url: &str) {
    let Some(net) = session_net(state) else {
        return;
    };
    let Some(inst) = net.instance() else { return };
    net.downloads.attach_to_target(&inst, target_id).await;
    security::on_tab_created(&inst, target_id, url).await;
    if url == "about:blank" {
        pages::aboutblank::show_dvd_screensaver_on_about_blank_tabs(&inst, &net).await;
    }
}

/// browser-use `NavigationCompleteEvent` for a tab: the downloads watchdog's
/// PDF check, then the security watchdog's bounce (bus order). browser-use's
/// `navigate` awaits this before it returns, so WP2's navigate calls it
/// (awaited) after the page load, with the requested URL.
pub async fn on_navigation_complete(state: &Arc<DaemonState>, target_id: &str, url: &str) {
    let Some(net) = session_net(state) else {
        return;
    };
    let Some(inst) = net.instance() else { return };
    net.downloads
        .on_navigation_complete(&inst, target_id, url)
        .await;
    security::on_navigation_complete(&inst, target_id, url).await;
}

/// browser-use DownloadsWatchdog `on_BrowserStateRequestEvent`: every
/// browser-state build also signals navigation-complete for the focused
/// tab (so a hostless URL is bounced and a PDF is saved on every /state).
pub async fn on_browser_state_request(state: &Arc<DaemonState>) {
    let Some(inst) = state.instance() else { return };
    let Ok(page) = inst.focused_page().await else {
        return;
    };
    let url = page.info().map(|t| t.url).unwrap_or_default();
    if url.is_empty() {
        return;
    }
    on_navigation_complete(state, page.target_id(), &url).await;
}

/// The CDP-driven part of browser-use's bus for one session: tab order
/// (`TargetAttached`/detached) and the about:blank watchdog's last-tab
/// recovery (`TabClosedEvent` comes from the target detaching).
async fn watch_browser_events(
    state: Weak<DaemonState>,
    net: Weak<SessionNet>,
    mut events: tokio::sync::broadcast::Receiver<BrowserEvent>,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        let ev = match events.recv().await {
            Ok(ev) => ev,
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return,
        };
        let (Some(state), Some(net)) = (state.upgrade(), net.upgrade()) else {
            return;
        };
        match ev {
            BrowserEvent::TabCreated { target_id, .. } => net.tabs.push(&target_id),
            BrowserEvent::TabClosed { target_id } => {
                net.tabs.remove(&target_id);
                tokio::spawn(async move { pages::aboutblank::on_tab_closed(&state, &net).await });
            }
            BrowserEvent::BrowserStopped { .. } => return,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::launch::LaunchConfig;

    #[test]
    fn exceptions_read_like_python() {
        let e: PyException = CdpError::Protocol {
            method: "Page.createIsolatedWorld".into(),
            code: -32000,
            message: "No frame for given id found".into(),
            data: None,
        }
        .into();
        assert_eq!(
            e.describe(),
            "RuntimeError: {'code': -32000, 'message': 'No frame for given id found'}"
        );
        let t: PyException = CdpError::Timeout {
            method: "Runtime.evaluate".into(),
            timeout: Duration::from_secs(60),
        }
        .into();
        assert!(t.describe().starts_with(
            "TimeoutError: CDP method 'Runtime.evaluate' did not respond within 60s."
        ));
        let dead: PyException = BrowserError::BrowserDead("Chrome exited".into()).into();
        assert!(dead.browser_dead);
        assert_eq!(
            PyException::key_error("result").describe(),
            "KeyError: 'result'"
        );
        assert_eq!(fmt_0f(2.5), "2");
        assert_eq!(fmt_0f(25.0), "25");
        assert_eq!(fmt_0f(f64::INFINITY), "inf");
    }

    #[tokio::test]
    async fn bounded_read_shapes() {
        let st = DaemonState::for_config(LaunchConfig::default());
        let route = Router::route("GET", "/console").unwrap();
        let slow = bounded_read(
            route,
            read_handler(|_st, _req| async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok(Response::ok(json!({})))
            }),
        );
        let resp = slow(
            st.clone(),
            Request::get("/console").with_query("timeout", "0.05"),
        )
        .await;
        assert_eq!(resp.status, 504);
        let msg = resp.json_value().unwrap()["message"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            msg.starts_with("GET /console exceeded 0s — the browser"),
            "{msg}"
        );
        let failing = bounded_read(
            route,
            read_handler(|_st, _req| async {
                Err(BrowserError::BrowserDead("gone".into()).into())
            }),
        );
        let resp = failing(st.clone(), Request::get("/console")).await;
        assert_eq!(resp.status, 500);
        let body = resp.json_value().unwrap();
        assert_eq!(body["browser_dead"], true);
        let m = body["message"].as_str().unwrap();
        assert!(m.contains("POST /stop") && m.contains("POST /start"), "{m}");
        assert!(st.session.lock().unwrap().browser_dead);
        // Unparseable timeouts fall back to 25.
        assert_eq!(
            read_timeout(&Request::get("/x").with_query("timeout", "soon")),
            25.0
        );
        assert_eq!(
            read_timeout(&Request::get("/x").with_query("timeout", " 3 ")),
            3.0
        );
    }

    #[tokio::test]
    async fn routes_register_and_need_a_session() {
        let st = DaemonState::for_config(LaunchConfig::default());
        let mut router = Router::with_stubs();
        register(&mut router);
        for (method, path, _) in routes() {
            let req = if method == "POST" {
                Request::post(path, json!({"code": "1"}))
            } else {
                Request::get(path).with_query("url", "http://127.0.0.1:1/")
            };
            let resp = router.dispatch(st.clone(), req).await;
            assert_ne!(resp.status, 501, "{method} {path} is installed");
            assert_eq!(resp.status, 400, "{method} {path} without a session");
        }
        let fetch = router
            .dispatch(
                st.clone(),
                Request::get("/fetch").with_query("url", "http://127.0.0.1:1/"),
            )
            .await;
        assert_eq!(
            fetch.json_value().unwrap(),
            &json!({"ok": false, "error": "session not started"})
        );
        let apis = router.dispatch(st.clone(), Request::get("/apis")).await;
        assert_eq!(apis.json_value().unwrap(), &json!({"error": "no har"}));
    }

    #[test]
    fn provenance_hook_observes() {
        let st = DaemonState::for_config(LaunchConfig::default());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        set_provenance_hook(
            &st,
            Some(Arc::new(move |p: &Provenance| {
                s2.lock().unwrap().push(p.clone())
            })),
        );
        report_provenance(
            &st,
            "GET /fetch",
            vec!["https://a/".into(), "https://a/".into()],
        );
        assert_eq!(
            seen.lock().unwrap()[0],
            Provenance {
                endpoint: "GET /fetch",
                sources: vec!["https://a/".into()]
            }
        );
        set_provenance_hook(&st, None);
        report_provenance(&st, "GET /fetch", vec![]);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
