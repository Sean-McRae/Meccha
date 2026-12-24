//! WP7 Control plane (spec Part A; Part C §8c-§8d, §11; Part G Part 5):
//! `/start`, `/act`, `/stop`, the owner lock, `bounded_read`, memory and
//! history, and the composition of every package's handlers into one
//! [`Router`] ([`compose`]).
//!
//! # How the other packages plug in
//!
//! Routes: each package installs its handlers on the router from its own
//! module; [`register_packages`] calls those installers (WP4's
//! `capture::register` today; the commented lines there are where the rest
//! land), and [`compose`] then wraps every route: `bounded_read` for the
//! routes Pyris bounds, panic and "raised" handling for the rest, and the
//! owner lock in front of everything. [`wire_packages`] adds the merged
//! packages' actions and hooks, and [`link_packages`] hands a package what
//! it reads from the others (WP4's `CaptureLinks`).
//!
//! Everything else the control plane needs from another package is a hook
//! on [`Wiring`] (per daemon, `state.ext::<Wiring>()`), empty until the
//! package sets it. Each hook names the Pyris function it stands for:
//!
//! | Hook | Pyris | Package |
//! |---|---|---|
//! | [`Wiring::add_action_source`] / [`Wiring::set_registry_builder`] | `make_tools` (registry at /start) | WP2, WP3 |
//! | [`Wiring::set_frame_act`] | `frame_act` | WP3 |
//! | [`Wiring::set_index`] | `session._pyris_frame_index`, `get_element_by_index` | WP1 |
//! | [`Wiring::set_frames`] | the pushed-frame store | WP5 |
//! | [`Wiring::set_stealth_scope`] | `reset_stealth_timer` | WP3 |
//! | [`Wiring::add_before_dispatch`] | `ensure_foreground` | WP3 |
//! | [`Wiring::add_after_dispatch`] | `_screencast_retarget` | WP5 |
//! | [`Wiring::add_teardown`] | `_teardown_screencast` | WP5 |
//! | [`Wiring::add_on_stop`] | browser-use `BrowserStopEvent` inside `session.kill()` (HAR write) | WP6 |
//! | [`Wiring::add_on_start`] | console capture, `install_dialog_handler`, HAR | WP6, WP3 |
//! | [`Wiring::set_state_build`] | `get_browser_state_summary` (what `/tabs` runs first) | WP1, WP6 |
//! | [`Wiring::set_dialog`] | `_pyris_pending_dialog` | WP3 |
//! | [`Wiring::set_keys`] | `valid_keys` | WP3 |
//! | [`Wiring::set_stream_client`] | the `stream_client` recipe | WP5 |
//! | [`Wiring::set_stream_op`] | `/stream` ops for the in-process tool | WP5 |
//! | [`Wiring::set_ws_handler`] | `/screencast`, `/stream` upgrades over HTTP | WP5 |
//! | [`Wiring::set_box_resolver`] | `_resolve_target(index=N)` for `/shot?clip_index=` | WP3 |

pub mod act;
pub mod bounded;
pub mod docs;
pub mod history;
pub mod http;
pub mod lock;
pub mod memory;
pub mod signals;
pub mod start;
pub mod stop;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
pub(crate) mod testkit;

use super::capture::{self, BoxResolver, CaptureLinks};
use super::dom::DomState;
use super::input;
use super::net;
use super::daemon_state::DaemonState;
use super::dispatch::{handler, Request, Response, Router, ROUTES};
use super::session::BrowserInstance;
use super::traits::{Action, ActionCtx, ActionError, ActionResult, FrameSource, IndexSource};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

pub use act::{dispatcher, ActionRegistry, SimpleRegistry};

/// A source of registry actions (WP2 builtins first, then WP3's Pyris
/// actions, which replace same-named builtins in place).
pub type ActionSource = Arc<dyn Fn() -> Vec<Arc<dyn Action>> + Send + Sync>;
/// Builds the session's registry (Pyris `make_tools`) from the sources.
pub type RegistryBuilder = Arc<dyn Fn(&[ActionSource]) -> Arc<dyn ActionRegistry> + Send + Sync>;
/// pyris: `frame_act(session, name, params)`.
pub type FrameAct =
    Arc<dyn Fn(ActionCtx, String, Map<String, Value>) -> BoxFuture<'static, Result<ActionResult, ActionError>> + Send + Sync>;
/// The last `/state`'s index for this daemon.
pub type IndexProvider = Arc<dyn Fn(&Arc<DaemonState>) -> Arc<dyn IndexSource> + Send + Sync>;
/// The pushed-frame store, when one is running.
pub type FramesProvider = Arc<dyn Fn(&Arc<DaemonState>) -> Option<Arc<dyn FrameSource>> + Send + Sync>;
/// pyris: `reset_stealth_timer`: run the future inside a fresh stealth
/// accumulator and return the intentional delay it reported, in seconds.
pub type StealthScope = Arc<dyn Fn(BoxFuture<'static, ()>) -> BoxFuture<'static, f64> + Send + Sync>;
/// A best-effort step over the live daemon.
pub type SessionHook = Arc<dyn Fn(Arc<DaemonState>) -> BoxFuture<'static, ()> + Send + Sync>;
/// Run after a successful launch: `(state, browser, har path)`.
pub type StartHook = Arc<dyn Fn(Arc<DaemonState>, Arc<BrowserInstance>, Option<String>) -> BoxFuture<'static, ()> + Send + Sync>;
/// pyris: `valid_keys`.
pub type KeysFn = Arc<dyn Fn() -> Vec<String> + Send + Sync>;
/// The `stream_client` text: `(host of the HTTP listener if any, owner)`.
pub type StreamClientFn = Arc<dyn Fn(Option<&str>, &str) -> String + Send + Sync>;
/// One `/stream` op for an in-process caller: `(state, client id, message
/// {op, ...params})` -> the reply the socket would send.
pub type StreamOpFn = Arc<dyn Fn(Arc<DaemonState>, String, Value) -> BoxFuture<'static, Value> + Send + Sync>;

/// WP3's pending-dialog state, as /act's staleness rule needs it.
#[derive(Clone)]
pub struct DialogHooks {
    /// `session._pyris_pending_dialog is not None`.
    pub pending: Arc<dyn Fn(&DaemonState) -> bool + Send + Sync>,
    /// `session._pyris_pending_dialog = None`.
    pub clear: Arc<dyn Fn(&DaemonState) + Send + Sync>,
}

/// The hooks other packages set on the control plane (see the module docs).
#[derive(Default)]
pub struct Wiring {
    action_sources: Mutex<Vec<ActionSource>>,
    registry_builder: Mutex<Option<RegistryBuilder>>,
    frame_act: Mutex<Option<FrameAct>>,
    index: Mutex<Option<IndexProvider>>,
    frames: Mutex<Option<FramesProvider>>,
    stealth_scope: Mutex<Option<StealthScope>>,
    before_dispatch: Mutex<Vec<SessionHook>>,
    after_dispatch: Mutex<Vec<SessionHook>>,
    teardown: Mutex<Vec<SessionHook>>,
    on_stop: Mutex<Vec<SessionHook>>,
    state_build: Mutex<Option<crate::browser::net::StateHook>>,
    on_start: Mutex<Vec<StartHook>>,
    dialog: Mutex<Option<DialogHooks>>,
    keys: Mutex<Option<KeysFn>>,
    stream_client: Mutex<Option<StreamClientFn>>,
    stream_op: Mutex<Option<StreamOpFn>>,
    ws: Mutex<Option<http::WsHandler>>,
    box_resolver: Mutex<Option<Arc<dyn BoxResolver>>>,
}

macro_rules! getter {
    ($get:ident, $set:ident, $field:ident, $t:ty) => {
        pub fn $set(&self, v: $t) {
            *self.$field.lock().unwrap() = Some(v);
        }
        pub fn $get(&self) -> Option<$t> {
            self.$field.lock().unwrap().clone()
        }
    };
}

macro_rules! list {
    ($get:ident, $add:ident, $field:ident, $t:ty) => {
        pub fn $add(&self, v: $t) {
            self.$field.lock().unwrap().push(v);
        }
        pub fn $get(&self) -> Vec<$t> {
            self.$field.lock().unwrap().clone()
        }
    };
}

impl Wiring {
    list!(action_sources, add_action_source, action_sources, ActionSource);
    list!(before_dispatch, add_before_dispatch, before_dispatch, SessionHook);
    list!(after_dispatch, add_after_dispatch, after_dispatch, SessionHook);
    list!(teardown, add_teardown, teardown, SessionHook);
    list!(on_stop, add_on_stop, on_stop, SessionHook);
    list!(on_start, add_on_start, on_start, StartHook);
    getter!(registry_builder, set_registry_builder, registry_builder, RegistryBuilder);
    getter!(frame_act, set_frame_act, frame_act, FrameAct);
    getter!(index_provider, set_index, index, IndexProvider);
    getter!(frames_provider, set_frames, frames, FramesProvider);
    getter!(stealth_scope, set_stealth_scope, stealth_scope, StealthScope);
    getter!(dialog, set_dialog, dialog, DialogHooks);
    getter!(keys, set_keys, keys, KeysFn);
    getter!(stream_client, set_stream_client, stream_client, StreamClientFn);
    getter!(stream_op, set_stream_op, stream_op, StreamOpFn);
    getter!(ws_handler, set_ws_handler, ws, http::WsHandler);
    getter!(box_resolver, set_box_resolver, box_resolver, Arc<dyn BoxResolver>);
    getter!(state_build, set_state_build, state_build, crate::browser::net::StateHook);

    /// The session registry from the sources (Pyris `make_tools`).
    pub fn build_registry(&self) -> Arc<dyn ActionRegistry> {
        let sources = self.action_sources();
        match self.registry_builder() {
            Some(b) => b(&sources),
            None => Arc::new(SimpleRegistry::from_sources(&sources)),
        }
    }

    /// The index of the last `/state` (empty until WP1 is wired).
    pub fn index(&self, state: &Arc<DaemonState>) -> Arc<dyn IndexSource> {
        match self.index_provider() {
            Some(p) => p(state),
            None => Arc::new(super::traits::FakeIndex::default()),
        }
    }

    pub fn frames(&self, state: &Arc<DaemonState>) -> Option<Arc<dyn FrameSource>> {
        self.frames_provider().and_then(|p| p(state))
    }
}

/// Run `fut` inside the stealth accumulator (if one is wired): its output
/// and the intentional delay it reported, in seconds.
pub async fn with_stealth<T, F>(w: &Wiring, fut: F) -> (T, f64)
where
    T: Send + 'static,
    F: std::future::Future<Output = T> + Send + 'static,
{
    match w.stealth_scope() {
        None => (fut.await, 0.0),
        Some(scope) => {
            let slot: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
            let s2 = slot.clone();
            let secs = scope(Box::pin(async move {
                let v = fut.await;
                *s2.lock().unwrap() = Some(v);
            }))
            .await;
            let v = slot.lock().unwrap().take();
            match v {
                Some(v) => (v, secs),
                // The scope must run the future to completion.
                None => panic!("stealth scope dropped the future it was given"),
            }
        }
    }
}

/// How this daemon names the temporary profiles it creates.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ProfileNaming {
    /// In-process (the Meccha tool): the core's per-process directories
    /// (`browser-use-user-data-dir-meccha-<pid>-…`), swept by pid liveness,
    /// so many Meccha processes can share a machine.
    #[default]
    Process,
    /// The loopback daemon on a port: Pyris's port-scoped marker
    /// `browser-use-user-data-dir-pyris-<PORT>-` and its startup sweep.
    Port(u16),
}

/// WP7's own per-daemon state (`state.ext::<ControlState>()`).
#[derive(Default)]
pub struct ControlState {
    /// `S['tools']`: the registry built by the last successful /start.
    pub tools: RwLock<Option<Arc<dyn ActionRegistry>>>,
    /// `host:port` of the loopback listener (the contract's `stream_client`).
    pub listen_host: Mutex<Option<String>>,
    pub naming: Mutex<ProfileNaming>,
    /// Pyris `PROJECT_DIR` (the upload allowlist's second root): the agent's
    /// working directory in the tool, the current directory over HTTP.
    pub project_dir: Mutex<Option<PathBuf>>,
}

impl ControlState {
    pub fn tools(&self) -> Option<Arc<dyn ActionRegistry>> {
        self.tools.read().unwrap().clone()
    }
}

/// Install WP7's own routes.
pub fn install(r: &mut Router) {
    r.set("POST", "/start", handler(start::start));
    r.set("POST", "/act", handler(act::act));
    r.set("POST", "/observer_note", handler(act::observer_note));
    r.set("POST", "/handoff", handler(lock::handoff));
    r.set("POST", "/heartbeat", handler(lock::heartbeat));
    r.set("GET", "/memory", handler(memory::memory));
    r.set("POST", "/memory", handler(memory::memory));
    r.set("GET", "/history", handler(history::history));
    r.set("POST", "/stop", handler(stop::stop));
}

/// Every merged package's routes (the rest stay 501 stubs until they land).
pub fn register_packages(r: &mut Router) {
    capture::register(r); // WP4: /shot /decode /diff /align
    // WP6: /apis /downloads /console /fetch and /js /tabs /frames /focus;
    // `wrap_routes` puts bounded_read around them with the rest.
    net::register_with(r, |_route, h| bounded::raising(h));
    // WP1: GET /state (and ?lite=1).
    r.set("GET", "/state", handler(state_route));
    // The other packages' routes plug in here as they merge, e.g.:
    //   crate::browser::stream::install(r);   // WP5: /screencast /stream
}

/// WP1's GET /state, after browser-use's BrowserStateRequestEvent has
/// reached WP6's downloads watchdog (the PDF check and security bounce
/// every full state build triggers; not for `?lite=1`, nor while a JS
/// dialog blocks the page and the build is skipped).
async fn state_route(st: Arc<DaemonState>, req: Request) -> Response {
    let lite = req
        .query_get("lite")
        .is_some_and(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes"));
    let blocked = st
        .ext::<DomState>()
        .dialog_source()
        .is_some_and(|d| super::pyfmt::truthy(&d.pending()));
    let full = st.instance().is_some() && !lite && !blocked;
    if full {
        net::on_browser_state_request(&st).await;
    }
    let resp = bounded::from_dom(super::dom::pyris_index::state(st.clone(), req).await);
    if full && resp.status == 200 {
        record_viewport(&st).await;
    }
    resp
}

/// browser-use's DOMWatchdog on a state capture: the page-info viewport
/// (`cssLayoutViewport`) becomes `_original_viewport_size`, which WP2's
/// scroll gesture centres on. Bounded and best-effort.
async fn record_viewport(st: &Arc<DaemonState>) {
    let Some(inst) = st.instance() else { return };
    let Ok(Ok(page)) = tokio::time::timeout(std::time::Duration::from_secs(2), inst.focused_page()).await else {
        return;
    };
    let Ok(m) = page
        .send_timeout("Page.getLayoutMetrics", Value::Null, std::time::Duration::from_secs(2))
        .await
    else {
        return;
    };
    let dim = |k: &str| m.get("cssLayoutViewport").and_then(|v| v.get(k)).and_then(Value::as_f64);
    if let (Some(w), Some(h)) = (dim("clientWidth"), dim("clientHeight")) {
        st.ext::<super::actions::hooks::EngineHooks>().set_original_viewport_size(w.trunc(), h.trunc());
    }
}

/// The merged packages' actions and hooks on a daemon's [`Wiring`].
pub fn wire_packages(w: &Wiring) {
    // WP2: browser-use's registry (the engine built-ins) under every source.
    w.set_registry_builder(Arc::new(|sources: &[ActionSource]| {
        Arc::new(act::EngineRegistry::from_sources(sources)) as Arc<dyn ActionRegistry>
    }));
    wire_input(w);
    // WP1: the selector map of the last /state (`ActionCtx.index`, WP4's
    // marks and clip_index), and browser-use's state build for WP6's /tabs
    // (which fires the downloads watchdog, as browser-use's does).
    w.set_index(Arc::new(|st: &Arc<DaemonState>| super::dom::index_source(st)));
    w.set_state_build(Arc::new(|st: Arc<DaemonState>| {
        Box::pin(async move {
            if let Some(inst) = st.instance() {
                super::dom::selector_map::get_browser_state_summary(&st, &inst)
                    .await
                    .map_err(net::PyException::runtime_error)?;
                record_viewport(&st).await;
            }
            net::on_browser_state_request(&st).await;
            Ok(())
        })
    }));
    // WP6: the watchdogs, HAR and console capture of a new session, and
    // browser-use's BrowserStopEvent (the HAR write) inside the kill.
    w.add_on_start(Arc::new(|st, inst, har| {
        Box::pin(async move { net::on_session_start(&st, &inst, har.as_deref()).await })
    }));
    w.add_on_stop(Arc::new(|st| Box::pin(async move { net::on_session_stop(&st).await })));
}

/// Hand each package what it reads from the others: WP4's
/// [`CaptureLinks`] (the `/state` index, the frame store, `_resolve_target`
/// and `PROJECT_DIR`, the same root the upload allowlist uses). Called when
/// a daemon is composed, at every `/start`, and when `PROJECT_DIR` is set.
/// Also WP6's state hook ([`Wiring::set_state_build`]).
pub fn link_packages(state: &Arc<DaemonState>) {
    let w = state.ext::<Wiring>();
    // WP6's /tabs runs WP1's whole state build first (WP6's own part of it
    // until WP1 sets one).
    net::set_state_hook(state, w.state_build());
    let project_dir = state.ext::<ControlState>().project_dir.lock().unwrap().clone();
    // WP3's link_capture adds its resolver (synthetic indices for /shot's
    // clip_index and marks) unless one is wired.
    input::link_capture(
        state,
        CaptureLinks {
            index: Some(w.index(state)),
            frames: w.frames(state),
            resolver: w.box_resolver(),
            project_dir,
        },
    );
}

/// WP3's part of [`wire_packages`]: pyris_input's 24 registry actions
/// (WP4's `screenshot` among them; after WP2's builtins, which they replace
/// by name), `frame_act`, the stealth accumulator, `ensure_foreground`
/// before every dispatch, its dialog handler and state, and `valid_keys`.
fn wire_input(w: &Wiring) {
    w.add_action_source(Arc::new(input::pyris_actions));
    w.set_frame_act(Arc::new(|ctx: ActionCtx, name: String, params: Map<String, Value>| {
        Box::pin(async move { input::frame_act(&ctx, &name, &params).await })
    }));
    w.set_stealth_scope(Arc::new(|fut: BoxFuture<'static, ()>| {
        Box::pin(async move {
            let acc = input::reset_stealth_timer();
            acc.scope(fut).await;
            acc.seconds()
        })
    }));
    w.add_before_dispatch(Arc::new(|st: Arc<DaemonState>| {
        Box::pin(async move {
            if let Some(inst) = st.instance() {
                if let Ok(page) = inst.focused_page().await {
                    input::ensure_foreground(&page).await;
                }
            }
        })
    }));
    w.add_on_start(Arc::new(|st: Arc<DaemonState>, inst: Arc<BrowserInstance>, _har| {
        Box::pin(async move {
            input::install_dialog_handler(&st, &inst);
            // WP1's /state reports (and re-arms) WP3's dialog state.
            st.ext::<DomState>().set_dialog_source(Arc::new(InputDialogs(Arc::downgrade(&st))));
        })
    }));
    w.set_dialog(DialogHooks {
        pending: Arc::new(|st: &DaemonState| {
            st.instance().is_some_and(|inst| input::pending_dialog(st, &inst).is_some())
        }),
        clear: Arc::new(|st: &DaemonState| {
            if let Some(inst) = st.instance() {
                input::clear_pending_dialog(st, &inst);
            }
        }),
    });
    w.set_keys(Arc::new(|| input::valid_keys().into_iter().map(str::to_string).collect()));
}

/// WP3's dialog state as WP1's [`super::dom::selector_map::DialogSource`].
struct InputDialogs(std::sync::Weak<DaemonState>);

impl super::dom::selector_map::DialogSource for InputDialogs {
    fn reassert(&self, st: Arc<DaemonState>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            if let Some(inst) = st.instance() {
                input::reassert_dialog_handler(&st, &inst);
            }
        })
    }
    fn pending(&self) -> Value {
        self.read(input::pending_dialog)
    }
    fn last(&self) -> Value {
        self.read(input::last_dialog)
    }
}

impl InputDialogs {
    fn read(&self, f: fn(&DaemonState, &Arc<BrowserInstance>) -> Option<Value>) -> Value {
        let Some(st) = self.0.upgrade() else { return Value::Null };
        let Some(inst) = st.instance() else { return Value::Null };
        f(&st, &inst).unwrap_or(Value::Null)
    }
}

/// The full daemon router: WP7's routes, every package's routes as they
/// land (501 stubs until then), Pyris's `bounded_read` on the routes it
/// bounds, and the owner lock in front.
pub fn compose() -> Router {
    let mut r = Router::with_stubs();
    install(&mut r);
    register_packages(&mut r);
    wrap_routes(&mut r);
    r.set_middleware(lock::middleware());
    r
}

/// Wrap every installed handler: `bounded_read` where Pyris bounds the
/// route; otherwise a handler that raised (or panicked) becomes aiohttp's
/// HTML 500, as an exception escaping a Pyris handler does.
pub fn wrap_routes(r: &mut Router) {
    let inner = r.clone();
    for route in ROUTES {
        let inner = inner.clone();
        let bounded = route.bounded_read;
        let route = *route;
        r.set(
            route.method,
            route.path,
            handler(move |st: Arc<DaemonState>, req: Request| {
                let inner = inner.clone();
                async move {
                    if bounded {
                        bounded::bounded_read(st, req, move |st, req| {
                            Box::pin(async move { inner.dispatch(st, req).await })
                        })
                        .await
                    } else {
                        bounded::unbounded(st, req, move |st, req| {
                            Box::pin(async move { inner.dispatch(st, req).await })
                        })
                        .await
                    }
                }
            }),
        );
        let _ = route;
    }
}

/// A daemon over `state` with the composed router: what the Meccha tool
/// and the HTTP listener both drive.
#[derive(Clone)]
pub struct Daemon {
    pub state: Arc<DaemonState>,
    pub router: Router,
}

impl Daemon {
    pub fn new(state: Arc<DaemonState>) -> Self {
        wire_packages(&state.ext::<Wiring>());
        link_packages(&state);
        Daemon {
            state,
            router: compose(),
        }
    }

    pub async fn call(&self, req: Request) -> Response {
        self.router.dispatch(self.state.clone(), req).await
    }
}
