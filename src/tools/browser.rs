//! The Meccha `Browser` tool: one tool whose `action` is an
//! endpoint or action name with its params, answered through the same
//! [`Daemon`] router the optional loopback listener serves.
//!
//! - One browser per Meccha process ([`Browser::global`]), and a second one, signed
//!   in nowhere, for the helpers that only look (see [`aside`]); launched on the
//!   first call that needs it and killed at process exit by the core.
//! - Client identity: every agent is a contract client id (`meccha-<session
//!   id>`). The root agent of a session tree owns the browser; a subagent is
//!   admitted as a co-driver (it may drive, never end the session) and gets
//!   a tab of its own, closed when it finishes ([`release_client`]).
//! - Output: the endpoint's JSON as the contract returns it, large multi-line text
//!   fields (the indexed DOM) printed raw below it; a screenshot, diff
//!   heatmap or saved image goes to the model as a picture.

use crate::browser::control::docs::{BROWSE_CONTRACT, GUIDE};
use crate::browser::control::lock::heartbeat_interval_s;
use crate::browser::control::act::{action_docs, registry};
use crate::browser::control::{ActionRegistry, ControlState, Daemon, Wiring};
use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::{Body, Request, Response, ROUTES};
use crate::browser::input::hands::{let_go_told, Hands};
use crate::browser::net::{self, Provenance};
use crate::pilot::press::Judged;
use crate::pilot::OWN;
use crate::browser::session::Browser;
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const TOOL_NAME: &str = "Browser";

/// Endpoints that answer without a browser (everything else starts one).
const NO_SESSION_NEEDED: &[&str] = &["help", "start", "stop", "memory", "history", "observer_note", "heartbeat", "handoff"];

/// How a reply says that the browser had to be opened anew, and why.
pub const REOPENED: &str = "new browser: ";

/// What Meccha itself knows of the page a call is for (`{sites, names}`),
/// added to the input while it is judged and shown (see [`placed`]); never
/// part of the call.
const PAGE: &str = "@page";

/// The site of the local files the browser may open.
const LOCAL: &str = "file://";

/// Largest picture sent to the model (as for Read).
const MAX_IMAGE_BYTES: usize = 3_750_000;
const MAX_IMAGE_SIDE: u32 = 2_048;
/// A string field longer than this with line breaks is printed below the
/// JSON instead of escaped inside it.
const RAW_FIELD_MIN: usize = 300;
const IMAGE_ATTACHED: &str = "The image is attached below.";

/// The contract's action space as browse.md documents it, for the description
/// while no action package is registered.
pub const BROWSER_ACTIONS: &[(&str, &str)] = &[
    ("batch", "steps,fast,film"),
    ("navigate", "url,new_tab"),
    ("go_back", ""),
    ("switch", "tab_id"),
    ("close", "tab_id"),
    ("wait", "seconds,for,gone,still"),
    ("scroll", "down,pages,until"),
    ("screenshot", "file_name"),
    ("save_as_pdf", ""),
    ("done", "text,success"),
    ("search", "query"),
    ("click", "index | frame_id,selector"),
    ("input", "index,text,clear | frame_id,selector"),
    ("send_keys", "keys"),
    ("upload_file", "path,index?"),
    ("dropdown_options", "index"),
    ("select_dropdown", "index,text"),
    ("find_text", "text"),
    ("find_elements", "selector"),
    ("search_page", "pattern"),
    ("evaluate", "code"),
    ("read_file", "file_name"),
    ("write_file", "file_name,content"),
    ("replace_file", "file_name,old_str,new_str"),
    ("element_bounds", "index"),
    ("viewport_size", "width?,height?"),
    ("mouse_move", "x,y"),
    ("mouse_click", "x,y,button,clicks"),
    ("mouse_down", "x,y,button"),
    ("mouse_up", "x,y,button"),
    ("mouse_hold", "x,y,index,seconds,button"),
    ("mouse_drag", "x1,y1,x2,y2 | do"),
    ("drag_native", "x1,y1,x2,y2"),
    ("mouse_wheel", "x,y,dx,dy"),
    ("touch_swipe", "x1,y1,x2,y2"),
    ("touch_tap", "x,y"),
    ("key_press", "key,modifiers,frame_id"),
    ("key_hold", "key,seconds"),
    ("key_down", "key,modifiers"),
    ("key_up", "key"),
    ("type_paced", "text,cps,jitter_pct"),
    ("wait_for_visual_change", "index | x,y,w,h,timeout_seconds,threshold"),
    ("stop_loading", ""),
    ("dialog_mode", "mode"),
    ("resolve_dialog", "accept,text"),
    ("show_window", ""),
];

/// Each endpoint in tool wording: (tool action, its params, what it does).
pub const ENDPOINTS: &[(&str, &str, &str)] = &[
    ("state", "lite?", "url/title/indexed DOM ([index] targets for click/input, cross-origin frames included), memory_keys, loop + visual signals; lite:1 = fast visible-element boxes of the main frame"),
    ("shot", "clip?,clip_index?,scale?,marks?,full?,fresh?,quality?,at?,keep?", "screenshot (shown to you) -> {path, visual, frame}; marks:1 draws [index] labels; keep: a file to save it in; at: the moment of a moving page, seconds after opening, or now. As a param of any action (shot:true, or \"x,y,w,h\" for a part) it comes with that action's answer"),
    ("decode", "clip?,clip_index?", "QR/barcode/datamatrix decode of the viewport or a region"),
    ("diff", "shot_a,shot_b,threshold?,min_area?", "changed regions between two screenshots + a heatmap image"),
    ("align", "img_a,img_b,y0?,x_min?,x_max?", "x offset where image B best matches inside image A"),
    ("js", "code,frame_id?|target_id?", "evaluate JS with the return value back (isolated world; DOM yes, page globals no)"),
    ("frames", "", "every frame incl. cross-origin, with frame_id"),
    ("focus", "", "which element/frame has keyboard focus"),
    ("tabs", "", "open tabs with ids/urls/titles"),
    ("apis", "", "XHR/fetch calls the page made (HAR), plus failed ones"),
    ("downloads", "", "files the browser downloaded, with paths"),
    ("console", "", "console output and uncaught exceptions from the page"),
    ("events", "n?", "what happened in all tabs, oldest first; each answer begins with what is new in it"),
    ("fetch", "url", "GET a URL with the session cookies; the tab never moves"),
    ("memory", "key?, value|append|delete", "persisted JSON store that survives restarts; reads without value/append/delete"),
    ("history", "n?", "your last actions + the repetition (loop) signal"),
    ("handoff", "to,co?,remove?", "transfer ownership, or admit/revoke a co-driver"),
    ("heartbeat", "", "owner liveness beacon (sent automatically)"),
    ("observer_note", "text", "observer-only mailbox"),
    ("start", "har?,proxy?,headless?,force?", "(re)launch with options; returns the whole contract"),
    ("stop", "", "close the browser session"),
    ("act", "action,params", "run one action by name (same as calling it directly)"),
];

// ---------------------------------------------------------------------------
// Identity

/// The contract client a Meccha agent is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    /// `meccha-<session id>`.
    pub id: String,
    /// The root agent of this session tree: the one that owns the browser.
    pub owner: String,
}

impl Client {
    /// The client for an agent session (`<root>-sub-<n>-<hex>` for a
    /// subagent).
    pub fn for_session(session_id: &str) -> Client {
        let root = session_id.split("-sub-").next().unwrap_or(session_id);
        Client {
            id: client_id_for(session_id),
            owner: client_id_for(root),
        }
    }
}

/// The client id of the agent with this session id.
pub fn client_id_for(session_id: &str) -> String {
    format!("meccha-{session_id}")
}

// ---------------------------------------------------------------------------
// The hub

/// A daemon plus the per-client tabs the tool keeps on it.
pub struct Hub {
    pub daemon: Daemon,
    /// Client id -> (browser pid, its tab's target id).
    tabs: Mutex<HashMap<String, (u32, String)>>,
    /// One call at a time: the focused tab is the daemon's, shared by all.
    turn: tokio::sync::Mutex<()>,
    beat: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// What the net package's provenance hook reported during the current call.
    provenance: Arc<Mutex<Vec<Provenance>>>,
    /// What the latest calls of each client were asked about under.
    judged: Mutex<HashMap<String, VecDeque<Kept>>>,
    /// Where a client was told to say what its presses do.
    told_unnamed: Mutex<std::collections::HashSet<(String, String)>>,
    /// Clients that know their page rests between two calls.
    told_of_rest: Mutex<std::collections::HashSet<String>>,
    /// Where every client has cookies of its own.
    apart: Option<Mutex<Places>>,
    /// Who sees to what a client's last call left down ([`Care`]).
    cares: Mutex<HashMap<String, tokio::task::AbortHandle>>,
}

/// A call as it was judged: when it was first looked at, and last.
struct Kept {
    call: String,
    first: Judged,
    last: Judged,
    at: Instant,
}

/// One question looks at the page once, however many parts of it want to
/// know.
const AT_ONCE: Duration = Duration::from_millis(150);
/// The longest a page is asked what a call would press; then the last view
/// tells.
const LOOKS: Duration = Duration::from_secs(6);

/// Ends the watch over a browser's presses.
struct Unwatched(Option<Arc<crate::browser::BrowserInstance>>);

impl Drop for Unwatched {
    fn drop(&mut self) {
        if let Some(inst) = &self.0 {
            meccha_browser::input::press::watch(inst, None);
        }
    }
}

/// What an agent may do in the browser without another question.
pub(crate) struct Rights {
    pub files: net::files::MayOpen,
    pub acts: crate::pilot::press::May,
}

/// Client id -> (browser pid, its place there; `None` for the browser's own).
#[derive(Default)]
struct Places {
    of: HashMap<String, (u32, Option<String>)>,
    /// The browser whose own place was given away.
    given: Option<u32>,
}

static HUB: OnceLock<Arc<Hub>> = OnceLock::new();

/// Tool-only hooks on the tool's daemon (`crate::browser::control::Wiring`).
/// The packages' own actions and hooks come from
/// [`crate::browser::control::wire_packages`], which every daemon gets.
pub fn wire(_w: &Wiring) {}

/// The process-wide hub over [`Browser::global`].
pub fn hub() -> Arc<Hub> {
    HUB.get_or_init(|| {
        crate::browser::host::on_capture(crate::security::browser_capture);
        crate::browser::host::cursor_travels(crate::motion::travels);
        crate::browser::host::agents_are_called(called);
        let state = DaemonState::new(Browser::global());
        wire(&state.ext::<Wiring>());
        Hub::new(state)
    })
    .clone()
}

/// The browser of the helpers that only look: apart from the main one, with
/// a profile of its own that is signed in nowhere. Whatever they click or
/// type there is not in the person's name. Opened when the first of them
/// needs it, closed when the last is done.
static ASIDE: OnceLock<Arc<Hub>> = OnceLock::new();

fn aside() -> Arc<Hub> {
    ASIDE
        .get_or_init(|| {
            crate::browser::host::on_capture(crate::security::browser_capture);
            let state = DaemonState::new(Browser::new(signed_out(crate::browser::LaunchConfig::from_env())));
            wire(&state.ext::<Wiring>());
            Hub::apart(Daemon::new(state))
        })
        .clone()
}

/// `config` for a browser that shares nothing with the person's.
fn signed_out(config: crate::browser::LaunchConfig) -> crate::browser::LaunchConfig {
    let mut own = crate::browser::LaunchConfig {
        profile: crate::browser::ProfileMode::Fresh,
        headless: config.headless.or(Some(true)),
        further: true,
        data_dir: config.data_dir.join("helpers"),
        ..config
    };
    own.extra_args.retain(|a| !a.starts_with("--user-data-dir") && !a.starts_with("--profile-directory"));
    own
}

/// A browser that only draws files for Read.
pub(crate) fn for_drawing() -> crate::browser::LaunchConfig {
    let config = crate::browser::LaunchConfig::from_env();
    let data_dir = config.data_dir.join("pages");
    crate::browser::LaunchConfig { headless: Some(true), extensions: false, data_dir, further: true, ..signed_out(config) }
}

/// A browser that is open already, the helpers' first.
pub(crate) fn one_open() -> Option<Arc<crate::browser::BrowserInstance>> {
    [ASIDE.get(), HUB.get()].into_iter().flatten().filter_map(|h| h.state().instance()).find(|i| i.is_alive())
}

/// The browser with this session's page: it, the page's address, its tab.
pub(crate) fn at_hand(session_id: &str) -> Option<(Arc<crate::browser::BrowserInstance>, String, String)> {
    let hub = open_hub(session_id)?;
    let inst = hub.state().instance().filter(|i| i.is_alive())?;
    let tab = hub.tab_of(&client_id_for(session_id))?;
    let address = inst.registry().get(&tab)?.url.clone();
    Some((inst, address, tab))
}

/// The agent of this session lets go of the keys and the button it holds
/// down in any page. What others hold there stays down. What it drags is put
/// back, not dropped where it is.
pub(crate) fn let_go(session_id: &str) {
    let Some(hub) = open_hub(session_id) else { return };
    let Some(inst) = hub.state().instance().filter(|i| i.is_alive()) else { return };
    let client = Client::for_session(session_id);
    let holds = hub.state().ext::<Hands>().holds(&client.id);
    match tokio::runtime::Handle::try_current() {
        Ok(rt) if holds => {
            inst.cdp().let_go_keys(&client.id);
            rt.spawn(async move {
                hub.rests(&client, true).await;
                inst.cdp().let_go(&client.id);
            });
        }
        _ => inst.cdp().let_go(&client.id),
    }
}

/// What agents call each other: the one the person talks to is main.
fn called(client: &str) -> String {
    let session = client.strip_prefix(client_id_for("").as_str()).unwrap_or(client);
    crate::tools::tell::name_of(session).unwrap_or_else(|| session.rsplit_once("-sub-").map_or_else(|| "main".into(), |(_, helper)| format!("the helper {helper}")))
}

/// The hub this session's calls go to.
fn hub_of(session_id: &str) -> Arc<Hub> {
    if crate::permissions::is_looker(session_id) { aside() } else { hub() }
}

/// [`hub_of`], where it is there already.
fn open_hub(session_id: &str) -> Option<&'static Arc<Hub>> {
    if crate::permissions::is_looker(session_id) { ASIDE.get() } else { HUB.get() }
}

/// The folder the browser's logins are kept in.
pub fn logins_dir() -> PathBuf {
    crate::browser::host::config_dir().join("browser")
}

/// With a person at the terminal the browser keeps its logins from one
/// session to the next, unless they turned that off.
pub fn keep_logins(config: Option<&Value>) {
    let asked = std::env::var("MECCHA_BROWSER_KEEP_LOGINS").ok().filter(|v| !v.trim().is_empty());
    if logins_wanted(asked.as_deref(), config) {
        crate::browser::kept::keep_logins_in(Some(logins_dir()));
    }
}

fn logins_wanted(env: Option<&str>, config: Option<&Value>) -> bool {
    match env {
        Some(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off"),
        None => config.and_then(|c| c["keep_logins"].as_bool()).unwrap_or(true),
    }
}

/// Close the browser if one is open; the next call opens a new one.
pub async fn close() {
    if HUB.get().is_some() {
        let _ = Browser::global().shutdown().await;
    }
    if let Some(hub) = ASIDE.get() {
        let _ = hub.state().browser.shutdown().await;
    }
}

/// Use `hub` as the process-wide hub (before the first Browser call);
/// false if one is already in use.
pub fn install_hub(hub: Arc<Hub>) -> bool {
    HUB.set(hub).is_ok()
}

impl Hub {
    pub fn new(state: Arc<DaemonState>) -> Arc<Hub> {
        Self::with_daemon(Daemon::new(state))
    }

    /// A hub over an already composed daemon (tests add routes to it).
    pub fn with_daemon(daemon: Daemon) -> Arc<Hub> {
        // Observe only: the hook records what came from the web; responses
        // are untouched.
        let provenance: Arc<Mutex<Vec<Provenance>>> = Arc::default();
        let sink = provenance.clone();
        net::set_provenance_hook(&daemon.state, Some(Arc::new(move |p: &Provenance| sink.lock().unwrap().push(p.clone()))));
        Arc::new(Hub {
            daemon,
            tabs: Mutex::new(HashMap::new()),
            cares: Mutex::default(),
            turn: tokio::sync::Mutex::new(()),
            beat: Mutex::new(None),
            provenance,
            judged: Mutex::default(),
            told_unnamed: Mutex::default(),
            told_of_rest: Mutex::default(),
            apart: None,
        })
    }

    /// [`Hub::with_daemon`] whose clients know nothing of each other.
    fn apart(daemon: Daemon) -> Arc<Hub> {
        let mut hub = Self::with_daemon(daemon);
        if let Some(hub) = Arc::get_mut(&mut hub) {
            hub.apart = Some(Mutex::default());
        }
        hub
    }

    /// The place of this client in the browser, made when there is none.
    async fn place_of(&self, inst: &crate::browser::BrowserInstance, client: &str) -> crate::browser::Result<Option<String>> {
        let Some(places) = &self.apart else { return Ok(None) };
        let known = places.lock().unwrap().of.get(client).filter(|(pid, _)| *pid == inst.pid()).map(|(_, p)| p.clone());
        if let Some(place) = known {
            return Ok(place);
        }
        // Where an older Chrome runs its extensions only in its own place, the
        // first client has that one, and nobody after it.
        let own = !inst.extensions_everywhere().await && places.lock().unwrap().given.replace(inst.pid()) != Some(inst.pid());
        let place = if own { None } else { Some(inst.new_place().await?) };
        places.lock().unwrap().of.insert(client.to_string(), (inst.pid(), place.clone()));
        Ok(place)
    }

    /// Until this machine has room for the helpers' browser, where none is
    /// open; after a while, why there is still none.
    async fn room(&self) -> Result<(), String> {
        crate::browser::launch::once_there_is_room(ROOM_WAIT, || async {
            let open = self.apart.is_none() || self.state().instance().is_some_and(|i| i.is_alive());
            if open { Ok(()) } else { crate::browser::launch::room_for_another() }
        })
        .await
        .map_err(|why| format!("Waiting for room for a browser: {why}. There is room once another one closes: call Browser again to go on waiting. Meanwhile WebFetch reads pages without a browser."))
    }

    pub fn state(&self) -> &Arc<DaemonState> {
        &self.daemon.state
    }

    async fn send(&self, req: Request) -> Response {
        self.daemon.call(req).await
    }

    /// The tab this client drives, if it has one in the live browser.
    pub fn tab_of(&self, client: &str) -> Option<String> {
        let inst = self.state().instance()?;
        let (pid, target) = self.tabs.lock().unwrap().get(client).cloned()?;
        (pid == inst.pid() && inst.registry().get(&target).is_some_and(|t| t.is_page())).then_some(target)
    }

    fn set_tab(&self, client: &str, target: String) {
        if let Some(inst) = self.state().instance() {
            self.tabs.lock().unwrap().insert(client.to_string(), (inst.pid(), target));
        }
    }

    /// POST /start as the owner when no session exists. When there was one
    /// and its browser is gone (its window closed, or it crashed), what to
    /// tell about the new one.
    async fn ensure_session(self: &Arc<Self>, client: &Client) -> Result<Option<String>, Response> {
        let old = self.state().instance();
        if old.as_ref().is_some_and(|i| i.is_alive()) {
            return Ok(None);
        }
        // One that is closing says how it ended a moment after it stops
        // answering (Windows takes a second); the new start would kill it.
        if let Some(old) = old.as_ref().filter(|i| i.exit_status().is_none()) {
            let _ = tokio::time::timeout(Duration::from_secs(3), old.wait_exit()).await;
        }
        // The new one is as visible as the old, and belongs to whom it did.
        let body = old.as_ref().map_or_else(|| json!({}), |i| json!({"force": true, "headless": i.headless()}));
        let owner = self.state().owner.lock().unwrap().owner.clone().filter(|o| old.is_some() && o.starts_with("meccha-"));
        let owner = owner.unwrap_or_else(|| client.owner.clone());
        let resp = self.send(Request::post("/start", body).with_client(&owner)).await;
        if resp.status != 200 {
            return Err(resp);
        }
        self.after_start();
        Ok(old.map(|i| {
            // Chrome ends well when its last window is closed.
            let closed = i.exit_status().is_none_or(|s| s.ends_with("exit status: 0") || s.ends_with("exit code: 0"));
            let why = if closed { "the window was closed" } else { "the browser stopped by itself" };
            let lost = if i.profile_is_temporary() { "; its pages and logins are gone" } else { "; its pages are gone" };
            format!("{REOPENED}{why} · opened a new one{lost}")
        }))
    }

    /// Opens the browser while the call that needs it is still being written.
    /// Only one without a window: an empty window is nothing to show anybody.
    /// What goes wrong is told by that call, which tries again.
    pub(crate) fn begin(self: &Arc<Self>, client: &Client) -> Option<tokio::task::JoinHandle<()>> {
        let unseen = crate::browser::launch::resolve_headless(self.state().browser.config().headless, |k| std::env::var(k).ok());
        if !unseen || self.state().instance().is_some() {
            return None;
        }
        let (hub, client) = (self.clone(), client.clone());
        Some(tokio::runtime::Handle::try_current().ok()?.spawn(async move {
            let _turn = hub.turn.lock().await;
            let _ = hub.ensure_session(&client).await;
        }))
    }

    /// A fresh session: the launch tab is the owner's; start beating.
    fn after_start(self: &Arc<Self>) {
        let state = self.state().clone();
        let Some(inst) = state.instance() else {
            return;
        };
        let owner = state.owner.lock().unwrap().owner.clone();
        self.tabs.lock().unwrap().retain(|_, (pid, _)| *pid == inst.pid());
        if let (Some(owner), Some(target)) = (owner.clone(), inst.focused_target()) {
            self.set_tab(&owner, target);
        }
        if owner.is_none() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let hub = self.clone();
        let pid = inst.pid();
        let task = rt.spawn(async move {
            let period = std::time::Duration::from_secs_f64(heartbeat_interval_s().max(0.05));
            loop {
                tokio::time::sleep(period).await;
                let live = hub.state().instance().is_some_and(|i| i.pid() == pid && i.is_alive());
                if !live {
                    break;
                }
                // Whoever owns it by now.
                let owner = hub.state().owner.lock().unwrap().owner.clone().unwrap_or_default();
                let _ = hub.send(Request::post("/heartbeat", json!({})).with_client(&owner)).await;
            }
        });
        if let Some(old) = self.beat.lock().unwrap().replace(task) {
            old.abort();
        }
    }

    /// Admit a client of this process as a co-driver of the session its
    /// tree (or another agent of this process) owns.
    async fn admit(&self, client: &Client) -> Option<Response> {
        let (owner, is_co) = {
            let o = self.state().owner.lock().unwrap();
            (o.owner.clone(), o.co_drivers.contains(&client.id))
        };
        let owner = owner?;
        if owner == client.id || is_co || !owner.starts_with("meccha-") {
            return None;
        }
        let r = self
            .send(Request::post("/handoff", json!({"to": client.id, "co": true})).with_client(&owner))
            .await;
        (r.status != 200).then_some(r)
    }

    /// `switch` also takes the name of another agent, for the tab that one is
    /// in. Who goes there at once needs none of its own first.
    fn goes_to(&self, client: &Client, call: &mut Call) {
        if call.action != "switch" {
            return;
        }
        let Some(wish) = call.params.get("tab_id").and_then(Value::as_str).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) else { return };
        let others: Vec<String> = self.tabs.lock().unwrap().keys().cloned().collect();
        let of = others.iter().find(|c| c.starts_with(&client.owner) && called(c).eq_ignore_ascii_case(&wish)).and_then(|c| self.tab_of(c));
        let Some(target) = of else { return };
        call.params.insert("tab_id".into(), json!(crate::browser::session::tab_id(&target)));
        if self.tab_of(&client.id).is_none() {
            self.set_tab(&client.id, target);
        }
    }

    /// Focus the client's own tab, opening one for a co-driver.
    async fn focus_tab(&self, client: &Client) -> Result<(), Response> {
        let Some(inst) = self.state().instance() else {
            return Ok(());
        };
        if !inst.is_alive() {
            return Ok(());
        }
        if let Some(t) = self.tab_of(&client.id) {
            inst.set_focus(&t);
            return Ok(());
        }
        let owner = self.state().owner.lock().unwrap().owner.clone();
        if owner.as_deref() == Some(client.id.as_str()) {
            // Every tab closed but the browser still there: a new one.
            let t = match inst.focused_target() {
                Some(t) => t,
                None => match inst.focused_page().await {
                    Ok(p) => p.target_id().to_string(),
                    Err(_) => return Ok(()),
                },
            };
            self.set_tab(&client.id, t);
            return Ok(());
        }
        let opened = match self.place_of(&inst, &client.id).await {
            Ok(place) => inst.new_page_in(place.as_deref(), None).await,
            Err(e) => Err(e),
        };
        match opened {
            Ok(page) => {
                let t = page.target_id().to_string();
                // A tab the engine opened: browser-use's TabCreatedEvent.
                net::on_tab_created(self.state(), &t, "about:blank").await;
                inst.set_focus(&t);
                self.set_tab(&client.id, t);
                Ok(())
            }
            Err(e) => Err(Response::json(500, json!({"ok": false, "error": format!("could not open a tab for this agent: {e}")}))),
        }
    }

    /// One tool call from `client`.
    pub async fn call(self: &Arc<Self>, client: &Client, input: &Value) -> Reply {
        self.call_with(client, input, None).await
    }

    /// [`Hub::call`] for an agent with `rights`: nothing is pressed that
    /// nobody was asked about.
    pub(crate) async fn call_with(self: &Arc<Self>, client: &Client, input: &Value, rights: Option<Rights>) -> Reply {
        let mut reply = self.call_read(client, input, rights).await;
        for guess in guesses(input) {
            reply.output.push_str(&format!("\n{guess}"));
        }
        reply
    }

    async fn call_read(self: &Arc<Self>, client: &Client, input: &Value, rights: Option<Rights>) -> Reply {
        let judged = rights.is_some().then(|| self.asked_under(&client.id, input)).unwrap_or_default();
        let mut call = match parse_call(input) {
            Ok(c) => c,
            Err(e) => return Reply::error(e),
        };
        // The same wish by its other name: all that `shot` knows of a page
        // is told whoever asks for a picture. (With a file name it is saved
        // there; between timed steps nothing may come in between.)
        if call.action == "screenshot" && call.params.get("file_name").is_none_or(Value::is_null) {
            call.action = "shot".into();
        }
        if call.action == "help" {
            let about = ["about", "topic", "name", "action"].iter().find_map(|k| call.params.get(*k).and_then(Value::as_str)).unwrap_or("");
            return Reply::text(help(registry(self.state()).as_ref(), about));
        }
        if !NO_SESSION_NEEDED.contains(&call.action.as_str()) {
            if let Err(waiting) = self.room().await {
                return Reply::error(waiting);
            }
        }
        let _turn = self.turn.lock().await;
        let hands = self.state().ext::<Hands>();
        let _mine = hands.begin(&client.id);
        let may = rights.map(|r| {
            net::files::allow(self.state(), r.files);
            r.acts
        });
        self.provenance.lock().unwrap().clear();
        crate::pilot::looked(self.state());
        let had_session = self.state().instance().is_some();
        let mut reopened = None;
        if !NO_SESSION_NEEDED.contains(&call.action.as_str()) {
            reopened = match self.ensure_session(client).await {
                Ok(r) => r,
                Err(r) => return Reply::from_response(&r),
            };
        }
        if self.state().instance().is_some() && call.action != "start" {
            if let Some(r) = self.admit(client).await {
                return Reply::from_response(&r);
            }
            self.goes_to(client, &mut call);
            if let Err(r) = self.focus_tab(client).await {
                return Reply::from_response(&r);
            }
        }
        let own = match (self.other_tab(&call), self.state().instance()) {
            (Some(Err(why)), _) => return Reply { is_error: true, ..Reply::text(json!({"ok": false, "error": why}).to_string()) },
            (Some(Ok(tab)), Some(inst)) => {
                call.params.shift_remove("tab_id");
                let own = self.tab_of(&client.id);
                inst.set_focus(&tab);
                own
            }
            _ => None,
        };
        if let Some(inst) = self.state().instance() {
            inst.cdp().together().turn(&client.id);
            let asked = inner(&call).filter(|_| call.action == "act");
            let asked = asked.as_ref().unwrap_or(&call);
            if let Some(why) = meccha_browser::beside::theirs(&inst, &asked.action, &Value::Object(asked.params.clone())).await {
                return Reply { is_error: true, ..Reply::text(json!({"ok": false, "error": why}).to_string()) };
            }
            // Shown to the agent as it is now, whoever was in it.
            if let Some(tab) = inst.focused_target().filter(|_| matches!(call.action.as_str(), "state" | "shot" | "read")) {
                inst.met(&tab, true).await;
            }
        }
        let stood = if leaves_asleep(&call) { None } else { meccha_browser::capture::rest::wake(self.state()).await };
        let guard = may.zip(self.state().instance()).map(|(may, inst)| {
            let guard = Arc::new(crate::pilot::press::Guard::new(&inst, judged, may));
            meccha_browser::input::press::watch(&inst, Some(guard.clone()));
            (inst, guard)
        });
        // Also where this call is given up on its way.
        let _over = Unwatched(guard.as_ref().map(|(inst, _)| inst.clone()));
        let mut reply = if reopened.is_some() && !starts_afresh(&call) {
            Reply { is_error: true, ..Reply::text(json!({"ok": false, "error": "the page this was for is gone; nothing done"}).to_string()) }
        } else {
            self.answer(client, &call, had_session).await
        };
        if let (Some(own), Some(inst)) = (own, self.state().instance()) {
            self.set_tab(&client.id, own.clone());
            inst.set_focus(&own);
        }
        // What nobody asked for but everybody has to know, whatever the call.
        let mut told: Vec<String> = reopened.into_iter().collect();
        if hands.held() {
            told.extend(self.let_go(client, &hands).await);
        }
        told.extend(hands.told(&client.id));
        if let Some(inst) = self.state().instance() {
            told.extend(inst.cdp().together().news(&client.id));
        }
        if let Some(site) = guard.as_ref().and_then(|(_, g)| g.unnamed()) {
            if self.told_unnamed.lock().unwrap().insert((client.id.clone(), site.clone())) {
                told.push(format!("({site} does not say what is at that place. Where a press there sends, buys, deletes, publishes or gives access, say so in the call: \"does\": \"sends the message\")"));
            }
        }
        if let Some(seconds) = stood.filter(|s| *s >= 1.0) {
            if self.told_of_rest.lock().unwrap().insert(client.id.clone()) {
                told.push(format!("(this page draws by itself; between two calls it rests, and stood still for {seconds:.0} s until now: `wait` lets it run)"));
            }
        }
        if call.action != "stop" {
            // Who asked for the console has them.
            told.extend(net::errors::since(self.state()).await.filter(|_| call.action != "console"));
            let others: std::collections::HashSet<String> = self.tabs.lock().unwrap().iter().filter(|(who, _)| **who != client.id).map(|(_, (_, tab))| tab.clone()).collect();
            let said = if call.action == "events" { None } else { Some(format!("{}\n{}", reply.output, told.join("\n"))) };
            told.extend(said.and_then(|said| crate::browser::sight::since(self.state(), &client.id, &others, &said)));
        }
        if !told.is_empty() {
            // After the line that answers, before what the page says.
            let answer = if reply.output.starts_with("HTTP ") { reply.output.find('\n').map_or(0, |i| i + 1) } else { 0 };
            let at = reply.output[answer..].find('\n').map_or(reply.output.len(), |i| answer + i);
            reply.output.insert_str(at, &format!("\n{}", told.join("\n")));
        }
        reply.provenance = std::mem::take(&mut *self.provenance.lock().unwrap());
        reply.looked = crate::pilot::looked(self.state());
        meccha_browser::capture::rest::rest(self.state()).await;
        reply
    }

    /// The person has written, or stopped the agent, between two calls.
    pub(crate) async fn rests(self: &Arc<Self>, client: &Client, stopped: bool) {
        let _turn = self.turn.lock().await;
        let hands = self.state().ext::<Hands>();
        let _mine = hands.begin(&client.id);
        let Some(inst) = self.state().instance() else { return };
        inst.cdp().together().turn(&client.id);
        if let Some(said) = self.let_go(client, &hands).await {
            hands.tell(&client.id, format!("({said})"));
        }
        if stopped {
            hands.put_back(self.state(), &client.id, "when the person stopped you").await;
        }
    }

    /// The person has written: no key stays down, and a button the agent had
    /// left down stands as a drag does.
    async fn let_go(self: &Arc<Self>, client: &Client, hands: &Arc<Hands>) -> Option<String> {
        let mut names = Vec::new();
        for (name, params) in hands.take_keys() {
            self.answer(client, &Call { action: "key_up".into(), params, timeout: None }, true).await;
            crate::pilot::film::let_go(self.state(), &name);
            names.push(name);
        }
        let mut said: Vec<String> = meccha_browser::input::drag::button_stands(self.state()).await.into_iter().collect();
        if !names.is_empty() {
            said.insert(0, let_go_told(&names));
        }
        (!said.is_empty()).then(|| said.join(" "))
    }

    /// Run the call in the live session.
    async fn answer(self: &Arc<Self>, client: &Client, call: &Call, had_session: bool) -> Reply {
        // With no session the tree's owner starts it; with one, the caller
        // speaks for itself (a co-driver may not restart or end it).
        let speaker = if call.action == "start" && !had_session { client.owner.clone() } else { client.id.clone() };
        if crate::pilot::handles(call) {
            let reply = crate::pilot::run(&self.daemon, &speaker, call).await;
            self.keep_tab(&client.id);
            return reply;
        }
        crate::pilot::passes(self.state(), call);
        let resp = self.send(call.request(&speaker)).await;
        if call.action == "start" && resp.status == 200 {
            self.after_start();
            if let (Some(t), Some(inst)) = (self.tab_of(&client.id), self.state().instance()) {
                inst.set_focus(&t);
            }
        }
        if call.action == "stop" && resp.status == 200 {
            self.tabs.lock().unwrap().clear();
            if let Some(b) = self.beat.lock().unwrap().take() {
                b.abort();
            }
        } else {
            self.keep_tab(&client.id);
        }
        Reply::from_response(&resp)
    }

    /// The address of the tab this client's call is for.
    fn address(&self, client: &str, call: &Call) -> Option<String> {
        let inst = self.state().instance().filter(|i| i.is_alive())?;
        let tab = self.other_tab(call).and_then(Result::ok).or_else(|| self.tab_of(client))?;
        inst.registry().get(&tab).map(|t| t.url.clone())
    }

    /// The tab a call that only looks names with `tab_id`: it is looked at,
    /// and the client stays in its own.
    fn other_tab(&self, call: &Call) -> Option<Result<String, String>> {
        let id = call.params.get("tab_id").and_then(Value::as_str).filter(|id| !id.is_empty())?;
        let looks = crate::pilot::press::does(&call.action) == Some(crate::pilot::press::Does::Looks) && crate::browser::beside::leaves_alone(&call.action);
        let inst = self.state().instance().filter(|_| looks)?;
        let tab = inst.registry().snapshot_in_order().into_iter().find(|t| t.is_page() && !t.crashed && t.target_id.ends_with(id));
        Some(tab.map(|t| t.target_id).ok_or_else(|| format!("no open tab is {id} (tabs lists them); nothing was looked at")))
    }

    /// `placed` with the page's own names for the elements it points at.
    fn named(&self, client: &Client, mut placed: Value) -> Value {
        let Ok(call) = parse_call(&placed) else { return placed };
        let names = self.tab_of(&client.id).map(|tab| crate::pilot::hide::names(self.state(), &tab, &call)).unwrap_or_default();
        if let (false, Some(o)) = (names.is_empty(), placed.as_object_mut()) {
            let page = o.entry(PAGE).or_insert_with(|| json!({}));
            // What was asked from the page just now is newer.
            let mut all = names;
            all.extend(page.get("names").and_then(Value::as_object).cloned().unwrap_or_default());
            page["names"] = Value::Object(all);
        }
        placed
    }

    /// What a call presses, asked from the page as it is now. The first and
    /// the last such look at a call are kept until it runs.
    fn judged(&self, client: &str, input: &Value, call: &Call, here: Option<String>) -> Judged {
        let key = unplaced(input).to_string();
        let just = self.judged.lock().unwrap().get(client).and_then(|all| all.iter().find(|k| k.call == key && k.at.elapsed() < AT_ONCE)).map(|k| k.last.clone());
        if let Some(just) = just {
            return just;
        }
        // A drag that stands is let go where the word that is said to it leads.
        let mut led = call.clone();
        if let Some(to) = call.params.get("do").and_then(Value::as_str).and_then(|word| self.state().ext::<Hands>().stands(client, word)) {
            // Put back, it presses nothing.
            if to[..2] == to[2..] {
                led.action = "mouse_move".into();
            }
            led.params.extend(["x1", "y1", "x2", "y2"].into_iter().zip(to).map(|(k, v)| (k.to_string(), json!(v))));
        }
        let call = &led;
        let tab = self.tab_of(client);
        let seen = tab.as_deref().map(|t| crate::pilot::press::Known::of(self.state(), t)).unwrap_or_default();
        let asked = tab.as_ref().and_then(|tab| {
            waited(tokio::time::timeout(LOOKS, async {
                let eye = crate::pilot::press::Eye::on(self.state(), tab).await;
                crate::pilot::press::judge(&seen, eye.as_ref(), call, here.clone()).await
            }))?
            .ok()
        });
        let judged = asked.or_else(|| now(crate::pilot::press::judge(&seen, None, call, here))).unwrap_or_default();
        let mut kept = self.judged.lock().unwrap();
        let all = kept.entry(client.to_string()).or_default();
        match all.iter_mut().find(|k| k.call == key) {
            Some(k) => (k.last, k.at) = (judged.clone(), Instant::now()),
            None => all.push_back(Kept { call: key, first: judged.clone(), last: judged.clone(), at: Instant::now() }),
        }
        if all.len() > 200 {
            all.pop_front();
        }
        judged
    }

    /// The first and the last look a call was asked about under; they are used
    /// once.
    fn asked_under(&self, client: &str, input: &Value) -> [Judged; 2] {
        let key = unplaced(input).to_string();
        let mut kept = self.judged.lock().unwrap();
        let Some(all) = kept.get_mut(client) else { return Default::default() };
        all.iter().position(|k| k.call == key).and_then(|i| all.remove(i)).map(|k| [k.first, k.last]).unwrap_or_default()
    }

    /// See [`placed`].
    #[cfg(test)]
    pub(crate) fn placed(self: &Arc<Self>, client: &Client, input: &Value) -> Value {
        let mut out = unplaced(input);
        if let Some(page) = page_of(Some(self), &client.id, input) {
            out[PAGE] = page;
        }
        out
    }

    /// See [`shown`].
    pub(crate) async fn shown(&self, client: &Client, placed: Value) -> Value {
        let placed = self.named(client, placed);
        let Ok(call) = parse_call(&placed) else { return placed };
        if !crate::pilot::hide::types(&call) {
            return placed;
        }
        crate::pilot::hide::masked(&placed, &self.secrets(client, &call).await)
    }

    /// What `call` would type into secret fields of this client's page. The
    /// page is asked only when no other agent's call has the browser.
    async fn secrets(&self, client: &Client, call: &Call) -> Vec<String> {
        let (Some(inst), Some(tab)) = (self.state().instance().filter(|i| i.is_alive()), self.tab_of(&client.id)) else {
            return Vec::new();
        };
        let turn = tokio::time::timeout(Duration::from_millis(500), self.turn.lock()).await.ok();
        if turn.is_some() {
            inst.set_focus(&tab);
        }
        crate::pilot::hide::secrets(&self.daemon, &client.id, &tab, call, turn.is_some()).await
    }

    /// The conversation goes on under another session id (`/clear`,
    /// `/resume`): what the old one owned here is the new one's.
    pub(crate) fn carry_over(self: &Arc<Self>, from: &str, to: &str) {
        {
            let mut tabs = self.tabs.lock().unwrap();
            if let Some(t) = tabs.remove(from) {
                tabs.insert(to.to_string(), t);
            }
        }
        // Subagents still at work keep the ids they have.
        let mut o = self.state().owner.lock().unwrap();
        if o.owner.as_deref() == Some(from) {
            o.owner = Some(to.to_string());
            o.co_drivers.remove(to);
        } else if o.co_drivers.remove(from) {
            o.co_drivers.insert(to.to_string());
        }
    }

    /// `switch`, `navigate{new_tab}` and popups move this client's tab.
    fn keep_tab(&self, client: &str) {
        if self.tab_of(client).is_some() {
            if let Some(t) = self.state().instance().and_then(|i| i.focused_target()) {
                self.set_tab(client, t);
            }
        }
    }

    /// A subagent finished: close its tab and revoke its co-driver seat.
    pub async fn release(&self, client_id: &str) {
        let _turn = self.turn.lock().await;
        // Before its hands are emptied: it is not let go where it stands.
        self.state().ext::<Hands>().put_back(self.state(), client_id, "at the end").await;
        crate::pilot::order::forget(self.state(), client_id).await;
        if let Some(inst) = self.state().instance() {
            inst.cdp().leaves(client_id);
        }
        let mine = self.tabs.lock().unwrap().remove(client_id);
        self.state().ext::<crate::browser::sight::Record>().forget(client_id);
        let owner = self.state().owner.lock().unwrap().owner.clone();
        if let (Some((pid, target)), Some(inst)) = (mine, self.state().instance()) {
            let shared = self.tabs.lock().unwrap().values().any(|(p, t)| *p == pid && *t == target);
            if inst.pid() == pid && inst.is_alive() && !shared && owner.as_deref() != Some(client_id) {
                if let Ok(page) = inst.page(&target).await {
                    let _ = page.close().await;
                }
                let back = owner.as_ref().and_then(|o| self.tabs.lock().unwrap().get(o).cloned());
                if let Some((_, t)) = back {
                    inst.set_focus(&t);
                }
            }
        }
        let place = self.apart.as_ref().and_then(|p| p.lock().unwrap().of.remove(client_id));
        if let (Some((pid, Some(place))), Some(inst)) = (place, self.state().instance()) {
            if inst.pid() == pid && inst.is_alive() {
                inst.close_place(&place).await;
            }
        }
        let is_co = self.state().owner.lock().unwrap().co_drivers.contains(client_id);
        if let (true, Some(owner)) = (is_co, owner) {
            let _ = self
                .send(Request::post("/handoff", json!({"to": client_id, "co": true, "remove": true})).with_client(&owner))
                .await;
        }
    }

    /// Close the browser when no helper has a seat in it any more.
    async fn close_if_unused(self: &Arc<Self>) {
        let owner = {
            let o = self.state().owner.lock().unwrap();
            o.owner.clone().filter(|_| o.co_drivers.is_empty())
        };
        if let (Some(owner), Some(_)) = (owner, self.state().instance()) {
            let _ = self.call(&Client { id: owner.clone(), owner }, &json!({"action": "stop"})).await;
        }
    }

    /// Whether this client has a tab or a co-driver seat here.
    pub fn knows(&self, client_id: &str) -> bool {
        self.tabs.lock().unwrap().contains_key(client_id) || self.state().owner.lock().unwrap().co_drivers.contains(client_id)
    }
}

/// How long one call waits for memory before it says so.
pub(super) const ROOM_WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// How long the helpers' browser waits for the next of them.
const STAYS_OPEN: std::time::Duration = std::time::Duration::from_secs(120);

/// An agent session ended (finished, stopped or interrupted): release its
/// tab. A no-op for agents that never used the browser.
pub fn release_client(session_id: &str) {
    let Some(hub) = open_hub(session_id).cloned() else {
        return;
    };
    let id = client_id_for(session_id);
    if !hub.knows(&id) {
        return;
    }
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        let looker = crate::permissions::is_looker(session_id);
        rt.spawn(async move {
            hub.release(&id).await;
            if looker {
                tokio::time::sleep(STAYS_OPEN).await;
                hub.close_if_unused().await;
            }
        });
    }
}

/// The session that drove the browser goes on as another (`/clear`,
/// `/resume`): its browser and tab stay its own.
pub fn carry_over(old_session: &str, new_session: &str) {
    if let Some(hub) = HUB.get().filter(|_| old_session != new_session) {
        hub.carry_over(&client_id_for(old_session), &client_id_for(new_session));
    }
}

/// Calls that act on the browser itself or on this machine, on no site.
const NO_SITE: &[&str] =
    &["help", "start", "stop", "memory", "history", "observer_note", "heartbeat", "handoff", "dialog_mode", "read_file", "write_file", "replace_file", "done"];

/// The site of an address: its host, with a port that is not the usual one.
pub fn site_of(url: &str) -> Option<String> {
    if crate::browser::net::files::is_file(url) {
        return Some(LOCAL.into());
    }
    let host = crate::security::egress::host_of(url)?;
    let port = reqwest::Url::parse(url.trim()).ok().and_then(|u| u.port());
    Some(port.map_or(host.clone(), |p| format!("{host}:{p}")))
}

/// The sites a call acts on, given the site its tab is on; "" for a step
/// whose site cannot be told. A call that only looks has the one it looks at.
fn sites_of(call: &Call, here: Option<String>) -> Vec<String> {
    let steps = crate::pilot::hide::steps_of(call);
    let quiet = steps.iter().all(looks_only);
    let (mut here, mut out) = (here, Vec::<String>::new());
    for c in steps.iter().filter(|c| !NO_SITE.contains(&c.action.as_str())) {
        let url = c.params.get("url").and_then(Value::as_str);
        let site = match c.action.as_str() {
            "navigate" => {
                here = url.and_then(site_of);
                here.clone()
            }
            "fetch" => url.and_then(site_of),
            "search" => {
                let engine = c.params.get("engine").and_then(Value::as_str).unwrap_or("duckduckgo");
                here = Some(format!("{}.com", engine.trim().to_ascii_lowercase()));
                here.clone()
            }
            // Steps only the engine can read.
            "batch" | "act" => None,
            _ => here.clone(),
        };
        let site = site.unwrap_or_default();
        if (quiet || !looks_only(c)) && !out.contains(&site) {
            out.push(site);
        }
        // A script may send to another place than the page it runs on.
        if let ("js" | "evaluate", Some(code)) = (c.action.as_str(), c.params.get("code").and_then(Value::as_str)) {
            for to in meccha_browser::input::press::sent_to(code).iter().filter_map(|url| site_of(url)) {
                if !out.contains(&to) {
                    out.push(to);
                }
            }
        }
    }
    out
}

/// `input` with the sites it is for and what it does there that cannot be
/// taken back, as the permission engine and the approval box take it. Whatever a caller wrote there itself is dropped.
pub fn placed(session_id: &str, tool: &str, input: &Value) -> Value {
    if tool == "Computer" {
        return super::computer::placed(session_id, input);
    }
    let mut out = input.clone();
    let (true, Some(o)) = (tool == TOOL_NAME, out.as_object_mut()) else { return out };
    o.shift_remove(PAGE);
    if let Some(page) = page_of(open_hub(session_id), &client_id_for(session_id), input) {
        o.insert(PAGE.into(), page);
    }
    out
}

/// What [`placed`] puts on a call of this client: the sites, and what it
/// presses there.
fn page_of(hub: Option<&Arc<Hub>>, client: &str, input: &Value) -> Option<Value> {
    let call = parse_call(input).ok()?;
    let here = hub.and_then(|h| h.address(client, &call)).as_deref().and_then(site_of);
    let sites = sites_of(&call, here.clone());
    if sites.is_empty() {
        return None;
    }
    let mut page = Map::new();
    // A page that is being made here buys and sends nothing.
    if !looks_only(&call) && sites.iter().any(|s| !crate::permissions::acts::own_machine(s)) {
        let judged = match hub {
            Some(hub) => hub.judged(client, input, &call, here),
            None => now(crate::pilot::press::judge(&Default::default(), None, &call, here)).unwrap_or_default(),
        };
        judged.put(&mut page);
    }
    page.insert("sites".into(), json!(sites));
    Some(Value::Object(page))
}

/// What is put on a script that runs on the page `here`.
#[cfg(test)]
pub(crate) fn page_of_script(here: &str, code: &str) -> Value {
    let call = parse_call(&json!({"action": "js", "code": code})).unwrap();
    let mut page = Map::new();
    page.insert("sites".into(), json!(sites_of(&call, site_of(here))));
    now(crate::pilot::press::judge(&Default::default(), None, &call, site_of(here))).unwrap().put(&mut page);
    Value::Object(page)
}

/// The answer of something that waits for nothing.
fn now<T>(asked: impl std::future::Future<Output = T>) -> Option<T> {
    futures_util::FutureExt::now_or_never(asked)
}

/// The answer of a page, for one who cannot wait in the runtime's own way.
fn waited<T>(asked: impl std::future::Future<Output = T>) -> Option<T> {
    let rt = tokio::runtime::Handle::try_current().ok()?;
    // With one thread nobody would read the answer meanwhile.
    (rt.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread).then(|| tokio::task::block_in_place(|| rt.block_on(asked)))
}

/// Whether the page names nothing where a placed call presses.
pub fn unread(input: &Value) -> bool {
    input.get(PAGE).is_some_and(|p| p.get("unnamed") == Some(&Value::Bool(true)))
}

/// The sites [`placed`] put on a call; "" stands for one that is not known.
pub fn sites(input: &Value) -> Vec<String> {
    input.get(PAGE).and_then(|p| p.get("sites")).and_then(Value::as_array).into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect()
}

/// `input` without what [`placed`] added.
pub fn unplaced(input: &Value) -> Value {
    let mut out = input.clone();
    if let Some(o) = out.as_object_mut() {
        o.shift_remove(PAGE);
    }
    out
}

/// A site as people read it.
pub fn site_name(site: &str) -> &str {
    if site == LOCAL { "local pages" } else { site }
}

/// The sites of a call as people read them; none that is not known.
pub fn site_names(input: &Value) -> Vec<String> {
    sites(input).iter().filter(|s| !s.is_empty()).map(|s| site_name(s).to_string()).collect()
}

/// What the page calls the element `at` (an index, or the caller's own
/// words for it) stands for, where Meccha knows.
pub fn name_of(input: &Value, at: &str) -> Option<String> {
    input.get(PAGE)?.get("names")?.get(at)?.as_str().map(str::to_string)
}

/// A step of a batch with what is known of the batch's page.
pub fn on_page(batch: &Value, step: &Value) -> Value {
    let mut step = unplaced(step);
    if let (Some(o), Some(page)) = (step.as_object_mut(), batch.get(PAGE)) {
        o.insert(PAGE.into(), page.clone());
    }
    step
}

/// [`placed`], with the page's own names for what it acts on and with what
/// is typed into secret fields as dots: the call as people may see it.
pub async fn shown(session_id: &str, tool: &str, input: &Value) -> Value {
    let out = placed(session_id, tool, input);
    match open_hub(session_id).filter(|_| tool == TOOL_NAME) {
        Some(hub) => hub.shown(&Client::for_session(session_id), out).await,
        None => out,
    }
}

/// What a call acts on as Meccha knows it now: the sites, and the page's own
/// names for what it points at (`names`); on the desktop the `program`.
pub fn acts_on(session_id: &str, tool: &str, input: &Value) -> Value {
    let placed = placed(session_id, tool, input);
    if tool != TOOL_NAME {
        return super::computer::acts_on(&placed);
    }
    let named = match open_hub(session_id) {
        Some(hub) => hub.named(&Client::for_session(session_id), placed),
        None => placed,
    };
    named.get(PAGE).cloned().unwrap_or_default()
}

/// Whether a page at rest may stay so: it is left, only looked at, or not
/// asked at all.
fn leaves_asleep(call: &Call) -> bool {
    match call.action.as_str() {
        "shot" | "navigate" | "tabs" | "apis" | "downloads" | "console" | "events" | "history" | "memory" | "fetch" | "stop" => true,
        "batch" => !call.params.get("film").is_some_and(|f| f != false)
            && call.params.get("steps").and_then(Value::as_array).is_some_and(|s| s.iter().all(|s| parse_call(s).is_ok_and(|c| c.action != "batch" && leaves_asleep(&c)))),
        _ => false,
    }
}

/// Whether a call makes sense in a browser that has only just opened: it
/// looks, or goes somewhere, rather than act on the page that was there.
fn starts_afresh(call: &Call) -> bool {
    match call.action.as_str() {
        "navigate" | "search" | "fetch" | "start" | "stop" | "memory" | "dialog_mode" => true,
        "act" => inner(call).is_some_and(|c| c.action != "act" && starts_afresh(&c)),
        "batch" => {
            let first = call.params.get("steps").and_then(Value::as_array).and_then(|s| parse_call(s.first()?).ok());
            first.is_some_and(|c| c.action != "batch" && starts_afresh(&c))
        }
        _ => looks_only(call),
    }
}

// ---------------------------------------------------------------------------
// Calls

/// A parsed tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub action: String,
    pub params: Map<String, Value>,
    pub timeout: Option<Value>,
}

/// `{action, params?, timeout?}`; keys beside those are params too (a
/// flattened call), and `params` may arrive as JSON text.
pub fn parse_call(input: &Value) -> Result<Call, String> {
    read_call(input).map(|(call, _)| call)
}

/// Parameters without the agent's word for what a press does, which is for
/// Meccha and not for the action.
fn without_words(params: &Map<String, Value>) -> Map<String, Value> {
    let mut out = params.clone();
    out.shift_remove("does");
    for (key, v) in out.iter_mut() {
        match v {
            Value::Object(inner) if key == "params" => *inner = without_words(inner),
            Value::Array(steps) if key == "steps" => steps.iter_mut().filter_map(Value::as_object_mut).for_each(|s| *s = without_words(s)),
            _ => {}
        }
    }
    out
}

/// The lengths of `input` and its steps whose unit was guessed, as they were
/// read: a wrong guess must be seen.
fn guesses(input: &Value) -> Vec<String> {
    let Ok((call, mut said)) = read_call(input) else { return Vec::new() };
    for step in call.params.get("steps").and_then(Value::as_array).into_iter().flatten() {
        for guess in guesses(step) {
            if !said.contains(&guess) {
                said.push(guess);
            }
        }
    }
    said
}

/// How long `action` is to last by the names others give it, in seconds:
/// `ms` says its unit. `duration` does not, and is read as milliseconds only
/// where seconds make no sense: then what was guessed is told.
fn length(action: &str, params: &mut Map<String, Value>) -> Option<String> {
    if params.contains_key("seconds") {
        return None;
    }
    let number = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
    for name in ["ms", "milliseconds", "duration_ms", "time_ms"] {
        if let Some(ms) = params.get(name).and_then(number) {
            params.shift_remove(name);
            params.insert("seconds".into(), json!(ms / 1000.0));
            return None;
        }
    }
    for name in ["secs", "sec"] {
        if let Some(n) = params.get(name).and_then(number) {
            params.shift_remove(name);
            params.insert("seconds".into(), json!(n));
            return None;
        }
    }
    let far = if action == "wait" { 1000.0 } else { 100.0 };
    for name in ["duration", "time", "timeout"] {
        if let Some(n) = params.get(name).and_then(number) {
            let given = params.shift_remove(name);
            let s = if n >= far { n / 1000.0 } else { n };
            params.insert("seconds".into(), given.filter(|g| s == n && g.is_number()).unwrap_or_else(|| json!(s)));
            return Some(format!("({action}: {name} {n} was read as {s} s; seconds: {s} says it plainly)"));
        }
    }
    None
}

fn read_call(input: &Value) -> Result<(Call, Vec<String>), String> {
    let obj = input.as_object().cloned().unwrap_or_default();
    let action = match obj.get("action") {
        Some(Value::String(a)) if !a.trim().is_empty() => a.trim().to_string(),
        _ => {
            return Err("action is required: an endpoint (state, shot, js, tabs, ...) or an action name (navigate, click, ...); \
                        action \"help\" lists them all"
                .into())
        }
    };
    let mut params = match obj.get("params") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(Value::String(s)) if s.trim().is_empty() => Map::new(),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(m)) => m,
            _ => return Err(format!("params must be an object, got {s:?}")),
        },
        Some(other) => return Err(format!("params must be an object, got {other}")),
    };
    for (k, v) in obj {
        if !matches!(k.as_str(), "action" | "params" | "timeout" | PAGE) {
            params.entry(k).or_insert(v);
        }
    }
    let action = usual_name(&action, &mut params);
    // A wait is not cut off by a time limit: it is as long as that.
    if let (true, Some(limit)) = (action == "wait", input.get("timeout").filter(|v| !v.is_null())) {
        params.entry("timeout").or_insert_with(|| limit.clone());
    }
    let guess = if matches!(action.as_str(), "wait" | "key_hold" | "mouse_hold") { length(&action, &mut params) } else { None };
    if action == "wait" {
        params.shift_remove("timeout");
    }
    let timeout = input.get("timeout").filter(|v| !v.is_null()).cloned();
    Ok((Call { action, params, timeout }, guess.into_iter().collect()))
}

/// Names other browser tools use for the same action, so a model that knows
/// them need not be told ours. Resolved here, before anything (permissions,
/// the egress gate, the daemon) looks at the call. The same goes for the
/// names of parameters, whichever name the action was called by.
fn usual_name(action: &str, params: &mut Map<String, Value>) -> String {
    let rename = |params: &mut Map<String, Value>, from: &str, to: &str| {
        if !params.contains_key(to) {
            if let Some(v) = params.shift_remove(from) {
                params.insert(to.into(), v);
            }
        }
    };
    let known = match action {
        "goto" | "go_to_url" | "open" => "navigate",
        "back" => "go_back",
        "type" | "type_text" | "input_text" => "input",
        "press" | "press_key" => "send_keys",
        "hover" => "mouse_move",
        "select" | "select_option" => "select_dropdown",
        "drag" => "mouse_drag",
        "upload" => "upload_file",
        "fill_form" => "fill",
        "snapshot" | "read_page" => "state",
        "get_page_text" => "read",
        "wait_for" => "wait",
        "scroll_to" => "find_text",
        // Several steps, filmed: looked at everywhere as the steps they are.
        "play" if !crate::pilot::order::is(params) => {
            params.insert("film".into(), json!(true));
            params.entry("steps").or_insert_with(|| json!([]));
            "batch"
        }
        other => other,
    };
    match known {
        "send_keys" => rename(params, "key", "keys"),
        // `keys` may be several: that is send_keys' to press.
        "key_press" if params.contains_key("keys") && !params.contains_key("key") => return "send_keys".into(),
        "input" => rename(params, "value", "text"),
        "scroll" => rename(params, "text", "until"),
        "select_dropdown" => {
            rename(params, "option", "text");
            rename(params, "value", "text");
        }
        "wait" => rename(params, "text", "for"),
        "js" | "evaluate" => {
            rename(params, "text", "code");
            rename(params, "script", "code");
            rename(params, "js", "code");
            rename(params, "expression", "code");
            if let Some(Value::String(f)) = params.get("function").filter(|_| !params.contains_key("code")).cloned() {
                params.shift_remove("function");
                params.insert("code".into(), json!(format!("({f})()")));
            }
        }
        "wait_for_visual_change" => {
            rename(params, "timeout", "timeout_seconds");
            rename(params, "seconds", "timeout_seconds");
        }
        _ => {}
    }
    // One key, whichever way it is written; several are not one.
    if matches!(known, "key_hold" | "key_down" | "key_up") {
        if let Some(Value::Array(one)) = params.get("keys").filter(|k| k.as_array().is_some_and(|k| k.len() == 1)) {
            let one = one[0].clone();
            params.insert("keys".into(), one);
        }
        rename(params, "keys", "key");
    }
    if matches!(known, "click" | "input" | "select_dropdown" | "upload_file" | "mouse_move") && !params.contains_key("index") {
        rename(params, "element", "target");
        rename(params, "ref", "target");
    }
    known.to_string()
}

/// The endpoint a tool action names, if any (`state` -> GET /state).
pub fn endpoint_of(action: &str) -> Option<(&'static str, &'static str)> {
    let path = format!("/{action}");
    ROUTES
        .iter()
        .find(|r| r.path == path && (r.method == "GET" || r.method == "POST"))
        .map(|r| (r.method, r.path))
}

/// A query value as a URL would carry it.
fn query_value(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(if *b { "1" } else { "0" }.into()),
        Value::Number(n) => Some(n.to_string()),
        Value::Array(items) if items.iter().all(Value::is_number) => {
            Some(items.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(","))
        }
        other => Some(other.to_string()),
    }
}

impl Call {
    /// The daemon request this call is (as `client`).
    pub fn request(&self, client: &str) -> Request {
        let own = Call { params: without_words(&self.params), ..self.clone() };
        own.request_as_it_is(client)
    }

    fn request_as_it_is(&self, client: &str) -> Request {
        let writes_memory = ["value", "append", "delete"].iter().any(|k| self.params.contains_key(*k));
        let mut req = match endpoint_of(&self.action) {
            // `act` itself: params are the /act body.
            Some((_, "/act")) => {
                let mut body = self.params.clone();
                if let Some(t) = &self.timeout {
                    body.entry("timeout").or_insert(t.clone());
                }
                Request::post("/act", Value::Object(body))
            }
            Some(("POST", path)) => Request::post(path, Value::Object(self.params.clone())),
            Some((_, "/memory")) if writes_memory => Request::post("/memory", Value::Object(self.params.clone())),
            Some((_, path)) => {
                let mut r = Request::get(path);
                for (k, v) in &self.params {
                    if let Some(s) = query_value(v) {
                        r = r.with_query(k, &s);
                    }
                }
                r
            }
            None => {
                let mut body = json!({"action": self.action, "params": self.params});
                if let Some(t) = &self.timeout {
                    body["timeout"] = t.clone();
                }
                Request::post("/act", body)
            }
        };
        if req.path != "/act" {
            if let Some(s) = self.timeout.as_ref().and_then(query_value) {
                req = req.with_query("timeout", &s);
            }
        }
        req.with_client(client)
    }
}

// ---------------------------------------------------------------------------
// Replies

/// What the tool returns.
#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub output: String,
    pub is_error: bool,
    /// An image file the reply names (a screenshot, a diff heatmap).
    pub image_path: Option<PathBuf>,
    /// Web-derived content the call returned, as the packages reported it
    /// (the net package's provenance hook): for Meccha's untrusted-content tracking.
    pub provenance: Vec<Provenance>,
    /// The pages it looked at, whole, whatever of them the reply tells.
    pub looked: Vec<crate::pilot::Looked>,
}

impl Reply {
    fn text(s: String) -> Reply {
        Reply {
            output: s,
            ..Default::default()
        }
    }

    pub(crate) fn error(s: String) -> Reply {
        Reply {
            output: s,
            is_error: true,
            ..Default::default()
        }
    }

    /// The model's view of a daemon response.
    pub fn from_response(resp: &Response) -> Reply {
        let status = if resp.status == 200 { String::new() } else { format!("HTTP {}\n", resp.status) };
        match &resp.body {
            Body::Json(v) => Reply {
                output: format!("{status}{}", render_json(&crate::pilot::once(v.clone()))),
                is_error: resp.status >= 400 || v.get("ok") == Some(&Value::Bool(false)),
                image_path: image_path_in(v),
                ..Default::default()
            },
            Body::Text(t) | Body::Html(t) => Reply {
                output: format!("{status}{t}"),
                is_error: resp.status >= 400,
                ..Default::default()
            },
            Body::Bytes { content_type, data } => Reply {
                output: format!("{status}[{} bytes of {content_type}]", data.len()),
                is_error: resp.status >= 400,
                ..Default::default()
            },
        }
    }

    pub fn into_outcome(self) -> ToolOutcome {
        let mut out = ToolOutcome {
            output: self.output,
            is_error: self.is_error,
            image: None,
        };
        if let Some(p) = self.image_path {
            match read_image(&p).map(|(bytes, kind, w, h)| super::picture::shot(&bytes, kind, p.display().to_string(), w, h)) {
                Ok((block, note)) => {
                    out.output.push_str("\n\n");
                    out.output.push_str(IMAGE_ATTACHED);
                    out.output.push_str(&note);
                    out.image = Some(block);
                }
                Err(why) => match smaller(&p) {
                    Some((bytes, (w, h), (width, height))) => {
                        out.output.push_str(&format!("\n\n{IMAGE_ATTACHED} (Shown at {w}x{h}, the file has {width}x{height}: a point seen here times {:.2} is the point there. shot with clip shows a part in full size.)", f64::from(width) / f64::from(w)));
                        out.image = Some(super::picture::block(&bytes, "image/png", p.display().to_string(), w, h));
                    }
                    None => out.output.push_str(&format!("\n\n({why})")),
                },
            }
        }
        out
    }
}

/// The JSON on one line, with each long multi-line string field (the
/// indexed DOM, a page's text) replaced by a marker and printed raw below.
pub fn render_json(v: &Value) -> String {
    let Value::Object(map) = v else {
        return v.to_string();
    };
    let mut head = Map::new();
    let mut tails = String::new();
    for (k, val) in map {
        match val {
            Value::String(s) if s.len() >= RAW_FIELD_MIN && s.contains('\n') => {
                head.insert(k.clone(), json!(format!("<{k}: below>")));
                tails.push_str(&format!("\n\n--- {k} ---\n{s}"));
            }
            _ => {
                head.insert(k.clone(), val.clone());
            }
        }
    }
    format!("{}{tails}", Value::Object(head))
}

fn is_image_name(p: &str) -> bool {
    let l = p.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".gif"].iter().any(|e| l.ends_with(e))
}

/// Image paths written into an action's text (`Screenshot saved to
/// /abs/screenshot_1.png`).
fn paths_in_text(text: &str) -> Vec<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(if cfg!(windows) { r#"(?i)\b([a-z]:[\\/][^:'"\n]+?\.(?:png|jpe?g|webp|gif))\b"# } else { r#"(?i)(/[^\s'"]+\.(?:png|jpe?g|webp|gif))\b"# }).unwrap());
    re.captures_iter(text).map(|c| c[1].to_string()).collect()
}

pub(crate) fn image_names(v: &Value) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for key in ["path", "heatmap_path"] {
        if let Some(s) = v.get(key).and_then(Value::as_str) {
            names.push(s.to_string());
        }
    }
    if let Some(list) = v.get("attachments").and_then(Value::as_array) {
        names.extend(list.iter().filter_map(Value::as_str).map(str::to_string));
    }
    if let Some(text) = v.get("extracted_content").and_then(Value::as_str) {
        names.extend(paths_in_text(text));
    }
    names.retain(|n| is_image_name(n));
    names
}

/// The image file a response names (`path`, `heatmap_path`,
/// `attachments`, a saved screenshot's path), else the last one a `batch`
/// step saved.
pub fn image_path_in(v: &Value) -> Option<PathBuf> {
    let found = |names: Vec<String>| names.into_iter().map(PathBuf::from).find(|p| p.is_file());
    if let Some(p) = found(image_names(v)) {
        return Some(p);
    }
    let steps = v.get("steps").and_then(Value::as_array)?;
    steps.iter().rev().find_map(|s| found(image_names(s)))
}

/// The picture block for `path`, or why it was not attached.
pub fn image_block(path: &Path) -> Result<crate::provider::Block, String> {
    read_image(path).map(|(bytes, media_type, width, height)| super::picture::block(&bytes, media_type, path.display().to_string(), width, height))
}

/// A picture too large to show, as large as it may be: its bytes, its size
/// now, and that of the file.
#[allow(clippy::type_complexity)]
fn smaller(path: &Path) -> Option<(Vec<u8>, (u32, u32), (u32, u32))> {
    let file = image::load_from_memory(&std::fs::read(path).ok()?).ok()?;
    let mut side = MAX_IMAGE_SIDE.min(file.width().max(file.height()));
    loop {
        let shown = file.resize(side, side, image::imageops::FilterType::Triangle);
        let mut out = std::io::Cursor::new(Vec::new());
        shown.write_to(&mut out, image::ImageFormat::Png).ok()?;
        if out.get_ref().len() <= MAX_IMAGE_BYTES {
            return Some((out.into_inner(), (shown.width(), shown.height()), (file.width(), file.height())));
        }
        side = side * 3 / 4;
    }
}

fn read_image(path: &Path) -> Result<(Vec<u8>, &'static str, u32, u32), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let (media_type, width, height) = crate::tools::fs_tools::image_info(&bytes)
        .ok_or_else(|| format!("{} is not a PNG/JPEG/GIF/WebP image", path.display()))?;
    if width.max(height) > MAX_IMAGE_SIDE || bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "{} is {width}x{height} ({} bytes): too large to show (limit {MAX_IMAGE_SIDE}px, {MAX_IMAGE_BYTES} bytes); take a clip or a smaller scale",
            path.display(),
            bytes.len()
        ));
    }
    Ok((bytes, media_type, width, height))
}

// ---------------------------------------------------------------------------
// The tool

/// The hub this agent's calls go to, which knows the folder it works in.
fn hub_for(ctx: &ToolContext) -> Arc<Hub> {
    let hub = hub_of(&ctx.session_id);
    let ctl = hub.state().ext::<ControlState>();
    let mut dir = ctl.project_dir.lock().unwrap();
    if dir.is_none() {
        *dir = Some(ctx.cwd.clone());
        drop(dir);
        crate::browser::control::link_packages(hub.state());
    }
    hub
}

/// The agent has asked for this tool by its name: its next call most likely
/// needs a browser (see [`Hub::begin`]).
pub(super) fn comes(ctx: &ToolContext) {
    if !cfg!(test) {
        hub_for(ctx).begin(&Client::for_session(&ctx.session_id));
    }
}

/// The `Browser` tool call.
pub fn browser_tool<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(browser_tool_unboxed(ctx, input))
}

async fn browser_tool_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let hub = hub_for(ctx);
    let client = Client::for_session(&ctx.session_id);
    let mut given = input.clone();
    let keep = crate::kept::asked(&mut given);
    let input = &given;
    crate::kept::begin(ctx);
    if !parse_call(input).is_ok_and(|c| looks_only(&c)) {
        super::record::acts(&ctx.session_id);
    }
    let care = Care::new(ctx, &hub, &client);
    let asks = hub.state().ext::<Hands>().asks(&client.id);
    let waits = parse_call(input).is_ok_and(|c| inner(&c).filter(|_| c.action == "act").unwrap_or(c).action == "wait");
    let call = super::so_far::watched(ctx, hub.call_with(&client, input, Some(Rights { files: openable(ctx), acts: may_act(ctx) })));
    tokio::pin!(call);
    // What the person writes meanwhile ends what goes on where it is; the
    // answer says how far it came. A colleague ends only what merely waits.
    let reply = tokio::select! {
        biased;
        () = crate::agent::person_wrote(ctx) => {
            asks.hold();
            call.as_mut().await
        }
        () = others_wrote(ctx), if waits => {
            asks.call();
            call.as_mut().await
        }
        reply = &mut call => reply,
    };
    drop(asks);
    care.goes_on();
    note_provenance(ctx, input, &reply);
    note_pages(ctx, &reply);
    let (picture, failed) = (reply.image_path.clone(), reply.is_error);
    let mut out = reply.into_outcome();
    let looks = parse_call(input).is_ok_and(|c| looks_only(&c));
    let after = crate::kept::after(&ctx.session_id, (!looks && !failed).then(|| crate::render::browser::action_phrase(input)).filter(|s| !s.is_empty()));
    if let (Some(path), Some(crate::provider::Block::Image { width, height, .. })) = (&picture, &out.image) {
        let size = std::fs::read(path).ok().and_then(|b| super::fs_tools::image_info(&b)).map_or((*width, *height), |(_, w, h)| (w, h));
        let k = (f64::from(*width) / f64::from(size.0.max(1)), f64::from(*height) / f64::from(size.1.max(1)));
        let shown = crate::kept::Shown {
            name: path.display().to_string(),
            at: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            seen: (*width, *height),
            after,
            ..Default::default()
        };
        crate::kept::keep(&ctx.session_dir, crate::kept::Source::File(path.clone()), shown.clone());
        // The page tells its words a moment later, and nobody waits for them:
        // then the list says once more what this picture is.
        let (state, shot, session_dir) = (hub.state().clone(), path.clone(), ctx.session_dir.clone());
        tokio::spawn(async move {
            let Some(there) = crate::browser::capture::words_in(&state, &shot).await else { return };
            let words = there.words.into_iter().map(|(w, [x, y, wide, high])| (w, [x * k.0, y * k.1, wide * k.0, high * k.1].map(|n| n.round() as i32))).collect();
            crate::kept::keep(&session_dir, crate::kept::Source::File(shot), crate::kept::Shown { of: there.page, words, ..shown });
        });
        crate::kept::written().await;
        if let Some(to) = keep.filter(|_| !failed) {
            out.output = format!("{}\n{}", out.output, crate::kept::save_as(ctx, &to, &path.display().to_string()).await);
        }
    } else if keep.is_some() {
        out.output.push_str("\nNo picture was saved: this answer has none.");
    }
    out.output.push_str(crate::kept::in_a_step(input).unwrap_or_default());
    out
}

/// Until a colleague has written or is done.
async fn others_wrote(ctx: &ToolContext) {
    while !crate::agent::others_wait(ctx) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// What a call left down (a key, a button, a drag that stands) is seen to when
/// the person writes or stops the agent, also while the agent thinks. Dropped
/// before it is told that the call ended, it takes that for a stop.
struct Care {
    ctx: ToolContext,
    hub: Arc<Hub>,
    client: Client,
    ended: bool,
}

impl Care {
    fn new(ctx: &ToolContext, hub: &Arc<Hub>, client: &Client) -> Care {
        // This call sees to it itself.
        if let Some(watch) = hub.cares.lock().unwrap().remove(&client.id) {
            watch.abort();
        }
        Care { ctx: ctx.clone(), hub: hub.clone(), client: client.clone(), ended: false }
    }

    fn goes_on(mut self) {
        self.ended = true;
        let hands = self.hub.state().ext::<Hands>();
        if !hands.holds(&self.client.id) {
            return;
        }
        let (ctx, hub, client) = (self.ctx.clone(), self.hub.clone(), self.client.clone());
        // Only the agent a person talks to can be stopped between two calls.
        let turn = crate::input::active_session().filter(|_| ctx.depth == 0);
        let stopped = async move {
            match turn {
                Some(turn) => turn.wait_interrupt().await,
                None => std::future::pending().await,
            }
        };
        let watch = tokio::spawn(async move {
            tokio::pin!(stopped);
            let stop = tokio::select! {
                biased;
                () = &mut stopped => true,
                () = crate::agent::person_wrote(&ctx) => false,
            };
            // It is done to its end, also when the next call begins.
            let rests = |stop: bool| {
                let (hub, client) = (hub.clone(), client.clone());
                tokio::spawn(async move { hub.rests(&client, stop).await })
            };
            let _ = rests(stop).await;
            // A drag that stands from now on is put back when it is stopped.
            if !stop && hands.holds(&client.id) {
                stopped.await;
                let _ = rests(true).await;
            }
        });
        self.hub.cares.lock().unwrap().insert(self.client.id.clone(), watch.abort_handle());
    }
}

impl Drop for Care {
    fn drop(&mut self) {
        let (false, Ok(rt)) = (self.ended, tokio::runtime::Handle::try_current()) else { return };
        let (hub, client) = (self.hub.clone(), self.client.clone());
        rt.spawn(async move { hub.rests(&client, true).await });
    }
}

/// The local files the browser opens for this agent: those in its working
/// folder and in the scratch folder that it may read without asking.
fn openable(ctx: &ToolContext) -> net::files::MayOpen {
    let roots: Vec<PathBuf> = [Some(ctx.cwd.as_path()), crate::permissions::scratch_dir()].into_iter().flatten().filter_map(|d| meccha_sys::path::canonicalize(&d).ok()).collect();
    let permissions = ctx.permissions.clone();
    Arc::new(move |path| {
        roots.iter().any(|r| path.starts_with(r)) && matches!(permissions.check("Read", &json!({"file_path": path})), crate::permissions::Decision::Allow)
    })
}

/// Whether the person lets an act of a page be done without a question: not
/// where a mission holds such acts for them, nor for a helper that only looks.
fn may_act(ctx: &ToolContext) -> crate::pilot::press::May {
    let (permissions, state) = (ctx.permissions.clone(), ctx.state.clone());
    let looker = crate::permissions::is_looker(&ctx.session_id);
    Arc::new(move |placed| {
        let unasked = permissions.nothing_waits();
        let held = !unasked && state.mission.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|m| m.is_live());
        let may = !looker && !held && matches!(permissions.check(TOOL_NAME, placed), crate::permissions::Decision::Allow);
        if may && unasked {
            crate::account::acts_of(TOOL_NAME, placed).into_iter().for_each(|act| state.account.did(act));
        }
        may
    })
}

/// Tell Meccha's security layer about web content a call returned (the net package's
/// provenance reports): the session is tainted, and each source is recorded
/// as an untrusted observation holding the content, as WebFetch's are.
/// Observe only; the reply is unchanged. (Every Browser result is also
/// third-party for `evidence::untrusted_tool`.)
fn note_provenance(ctx: &ToolContext, input: &Value, reply: &Reply) {
    // A failure that quotes the page (what covers a button, what else is
    // there) is as much its words as a success.
    if reply.provenance.is_empty() {
        return;
    }
    ctx.state.memory.taint();
    let content: String = reply.output.chars().take(crate::evidence::WEB_CONTENT_CAP).collect();
    let mut log = ctx.state.observations.lock().unwrap();
    let mut seen = std::collections::HashSet::new();
    for p in &reply.provenance {
        let source = p.sources.first().cloned().unwrap_or_default();
        if !seen.insert(source.clone()) {
            continue;
        }
        let mut o = crate::evidence::observe("", TOOL_NAME, input, &reply.output, reply.is_error, &ctx.cwd, &|_| true);
        o.untrusted = true;
        o.source = source;
        o.content = Some(content.clone());
        log.record(o);
    }
}

/// A page the agent saw in the browser is one it opened, as a page fetched by
/// any other tool is: its answer may name it and quote what stood on it.
fn note_pages(ctx: &ToolContext, reply: &Reply) {
    use crate::research::citations::record_page;
    for page in &reply.looked {
        record_page(&ctx.session_id, &page.url, page.status, &page.text);
    }
    // What a script read, or a request with the page's cookies: the reply has it.
    for p in reply.provenance.iter().filter(|p| !reply.is_error && matches!(p.endpoint, "POST /js" | "GET /fetch")) {
        let answered = serde_json::Deserializer::from_str(&reply.output).into_iter::<Value>().next().and_then(Result::ok);
        let status = answered.filter(|_| p.endpoint == "GET /fetch").and_then(|v| v["status"].as_u64()).and_then(|s| u16::try_from(s).ok());
        // The address asked for and the one it led to.
        p.sources.iter().for_each(|url| record_page(&ctx.session_id, url, status, &reply.output));
    }
}

/// `(name, "p1,p2")` for each registered action, else the contract's catalogue.
fn action_signatures(reg: &dyn ActionRegistry) -> Vec<(String, String)> {
    let names = reg.names();
    if names.is_empty() {
        return BROWSER_ACTIONS.iter().map(|(n, p)| (n.to_string(), p.to_string())).collect();
    }
    names
        .into_iter()
        .map(|n| {
            let params = reg.params(&n).unwrap_or(&[]).iter().map(|p| p.name).collect::<Vec<_>>().join(",");
            (n, params)
        })
        .collect()
}

fn sig((name, params): &(String, String)) -> String {
    if params.is_empty() {
        name.clone()
    } else {
        format!("{name}{{{params}}}")
    }
}

/// The tool description: how to use it in a few lines, then every endpoint,
/// and action by name. It goes out with every request, so it
/// stays small; `help` has the rest.
pub fn description(reg: &dyn ActionRegistry) -> String {
    let mut d = String::from(
        "Drive a real Chrome on any site. navigate{url} shows the page as it is, in text: [index] per control, grids as rows. That is all you \
         need to decide; its source is for debugging. Act by index, or target: a description: click{target:\"Save\"}, \
         input{target,text}, fill{fields:{Email:\"a@b.c\",Country:\"Peru\",Terms:true},submit}. send_keys{keys:\"Enter\"} is the \
         keyboard: Tab, ArrowDown, Control+a, several apart by spaces. Each action, a key too, replies with how what changed now \
         looks: decide the next from that. A step takes a second; hundreds are fine. shot for pictures (each stays, Mark saves or marks one later); play for what moves by itself: with steps, input over time answered with timed pictures; with an order, hands that follow it at every new picture while you think. help{about:NAME} \
         explains any name below.\n\nEndpoints: ",
    );
    let eps: Vec<&str> = ENDPOINTS.iter().map(|(name, _, _)| *name).collect();
    d.push_str(&eps.join(" "));
    let mut names: Vec<String> = OWN.iter().map(|(name, _, _)| name.to_string()).collect();
    names.extend(action_signatures(reg).into_iter().map(|(name, _)| name));
    d.push_str(&format!("\nActions: {}", names.join(" ")));
    d
}

/// `help`: the guide; `about` one name or section; or everything.
pub fn help(reg: &dyn ActionRegistry, about: &str) -> String {
    let about = about.trim().trim_start_matches('/').to_lowercase();
    match about.as_str() {
        "" => GUIDE.trim_end().to_string(),
        "all" => help_text(reg),
        _ => help_about(reg, &about).unwrap_or_else(|| {
            format!("no action, endpoint or section is called {about:?}.\n\n{}", GUIDE.trim_end())
        }),
    }
}

/// The contract's sections by their first word: `(name, text)`.
fn sections() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![("setup".into(), String::new())];
    for l in BROWSE_CONTRACT.lines() {
        let word = l.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("").to_lowercase();
        if ["eyes", "hands", "memory", "collaboration", "gotchas", "timing"].contains(&word.as_str()) && !l.starts_with([' ', '-']) {
            out.push((word, String::new()));
        }
        if let Some((_, text)) = out.last_mut() {
            text.push_str(l);
            text.push('\n');
        }
    }
    out
}

/// One name's signature and documentation, and each paragraph of the
/// contract that speaks of it.
fn help_about(reg: &dyn ActionRegistry, about: &str) -> Option<String> {
    let mut out = String::new();
    if let Some((name, params, what)) = OWN.iter().chain(ENDPOINTS).find(|(n, _, _)| *n == about) {
        out.push_str(&format!("{name}{{{params}}}: {what}\n"));
    }
    if let Some(doc) = action_docs(reg).get(about) {
        let params: Vec<&str> = doc["params"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        out.push_str(&format!("{about}{{{}}}: {}\n", params.join(","), doc["description"].as_str().unwrap_or("")));
    }
    // A section named like an endpoint (`memory`) follows its signature.
    if let Some((_, text)) = sections().into_iter().find(|(n, _)| n == about) {
        out.push_str(text.trim_end());
        return Some(out);
    }
    if out.is_empty() {
        return None;
    }
    let word = regex::Regex::new(&format!(r"\b{}\b", regex::escape(about))).ok()?;
    let mut paragraph = String::new();
    let mut take = |p: &mut String| {
        if word.is_match(p) {
            out.push('\n');
            out.push_str(p.trim_end());
            out.push('\n');
        }
        p.clear();
    };
    for l in BROWSE_CONTRACT.lines() {
        if l.starts_with("- ") || l.is_empty() || !l.starts_with(' ') {
            take(&mut paragraph);
        }
        paragraph.push_str(l);
        paragraph.push('\n');
    }
    take(&mut paragraph);
    Some(out.trim_end().to_string())
}

/// `help {about: "all"}`: the guide, the whole contract and the live docs.
pub fn help_text(reg: &dyn ActionRegistry) -> String {
    let mut out = format!("{}\n\n# The whole contract\n\n{}", GUIDE.trim_end(), BROWSE_CONTRACT.trim_end());
    out.push_str("\n\n# Action docs\n");
    for (name, params, what) in OWN {
        out.push_str(&format!("- {name}{{{params}}}: {what}\n"));
    }
    let docs = action_docs(reg);
    if docs.is_empty() {
        out.push_str("(no action package is registered in this build; the contract's catalogue:)\n");
        for s in action_signatures(reg) {
            out.push_str(&format!("- {}\n", sig(&s)));
        }
    }
    for (name, doc) in &docs {
        let params: Vec<&str> = doc["params"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let text = doc["description"].as_str().unwrap_or("");
        out.push_str(&format!("- {name}{{{}}}: {text}\n", params.join(",")));
    }
    out.push_str("\n# Endpoints\n");
    for (name, params, what) in ENDPOINTS {
        let (method, path) = endpoint_of(name).unwrap_or(("POST", "/act"));
        out.push_str(&format!("- {name} ({method} {path}) {{{params}}}: {what}\n"));
    }
    out
}

static DESCRIPTION: OnceLock<String> = OnceLock::new();

/// The tool's schema. Its description is fixed for the process, so the
/// cached prompt stays valid.
pub fn tool_def() -> ToolDef {
    // From the packages' wiring, without creating the hub (listing tools
    // must not start anything).
    let desc = DESCRIPTION.get_or_init(|| {
        let w = Wiring::default();
        crate::browser::control::wire_packages(&w);
        wire(&w);
        description(w.build_registry().as_ref())
    });
    ToolDef::new(
        TOOL_NAME,
        desc,
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string"},
                "params": {"type": "object", "description": "The action's parameters, e.g. {\"url\": \"https://example.com\"}"},
                "timeout": {"type": "number", "description": "Seconds"}
            },
            "required": ["action"]
        }),
    )
}

// ---------------------------------------------------------------------------
// UI and permissions

fn short(s: &str, n: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= n {
        flat
    } else {
        format!("{}…", flat.chars().take(n.saturating_sub(1)).collect::<String>())
    }
}

/// `navigate https://a.test`, `click [12]`, `key_press Enter` for a call.
pub fn call_label(input: &Value) -> String {
    let Ok(call) = parse_call(input) else {
        return String::new();
    };
    let p = &call.params;
    let s = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_string);
    let n = |k: &str| p.get(k).filter(|v| v.is_number()).map(Value::to_string);
    let target = if let Some(u) = s("url") {
        u
    } else if let Some(i) = n("index") {
        format!("[{i}]")
    } else if let Some(t) = s("target").or_else(|| s("for")) {
        let to = s("to").map(|t| format!(" to \"{}\"", short(&t, 30))).unwrap_or_default();
        format!("\"{}\"{to}", short(&t, 40))
    } else if let Some(f) = p.get("fields").and_then(Value::as_object) {
        short(&f.keys().cloned().collect::<Vec<_>>().join(", "), 50)
    } else if let (Some(x), Some(y)) = (n("x"), n("y")) {
        match name_of(input, &format!("{x}, {y}")) {
            Some(name) => format!("\"{}\" ({x}, {y})", short(&name, 40)),
            None => format!("({x}, {y})"),
        }
    } else if let Some(k) = s("key").or_else(|| s("keys")) {
        k
    } else if let Some(t) = s("text").or_else(|| s("pattern")).or_else(|| s("query")) {
        format!("\"{}\"", short(&t, 40))
    } else if let Some(c) = s("code") {
        short(&c, 50)
    } else if let Some(o) = s("op").or_else(|| s("action")).or_else(|| s("selector")).or_else(|| s("to")) {
        o
    } else if let Some(steps) = p.get("steps").and_then(Value::as_array) {
        format!("{} steps", steps.len())
    } else {
        String::new()
    };
    if target.is_empty() {
        call.action
    } else {
        format!("{} {target}", call.action)
    }
}

/// Calls that only look (no page interaction): never asked about.
pub fn is_read_only(input: &Value) -> bool {
    parse_call(input).map_or(true, |c| looks_only(&c))
}

/// Looking, and moving the view or the pointer, which is how one looks.
pub(crate) fn looks_only(call: &Call) -> bool {
    match call.action.as_str() {
        "help" | "state" | "shot" | "decode" | "diff" | "align" | "frames" | "focus" | "tabs" | "apis" | "downloads"
        | "console" | "events" | "history" | "heartbeat" | "screenshot" | "viewport_size" | "element_bounds" | "find_text"
        | "find_elements" | "search_page" | "dropdown_options" | "wait" | "wait_for_visual_change" | "find" | "read"
        | "scroll" | "mouse_wheel" | "mouse_move" | "switch" => true,
        "memory" => !["value", "append", "delete"].iter().any(|k| call.params.contains_key(*k)),
        // How an order goes, or its end.
        "play" => !["code", "state", "start"].iter().any(|k| call.params.contains_key(*k)),
        // As good as what they run.
        "act" => call.params.get("action").is_some_and(Value::is_string) && inner(call).is_some_and(|c| c.action != "act" && looks_only(&c)),
        "batch" => match call.params.get("steps").and_then(Value::as_array) {
            Some(steps) => {
                !steps.is_empty() && steps.iter().all(|s| parse_call(s).is_ok_and(|c| looks_only(&c)))
            }
            None => false,
        },
        _ => false,
    }
}

/// Whether the call, or a step of it, gives a file of the person's to a page.
pub fn hands_over_a_file(input: &Value) -> bool {
    fn gives(call: &Call) -> bool {
        match call.action.as_str() {
            "act" => inner(call).is_some_and(|c| c.action != "act" && gives(&c)),
            "batch" | "play" => call.params.get("steps").and_then(Value::as_array).is_some_and(|steps| steps.iter().any(|s| parse_call(s).is_ok_and(|c| c.action != "batch" && gives(&c)))),
            action => action == "upload_file",
        }
    }
    parse_call(input).is_ok_and(|c| gives(&c))
}

/// The action `act {action, params}` runs.
pub(crate) fn inner(call: &Call) -> Option<Call> {
    let params = call.params.get("params").cloned().unwrap_or_else(|| json!({}));
    parse_call(&json!({"action": call.params.get("action")?, "params": params})).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::control::SimpleRegistry;
    use std::collections::BTreeSet;

    #[test]
    fn logins_are_kept_unless_the_person_turned_it_off() {
        assert!(logins_wanted(None, None) && logins_wanted(None, Some(&json!({"headless": true}))));
        assert!(!logins_wanted(None, Some(&json!({"keep_logins": false}))));
        assert!(!logins_wanted(Some("0"), None) && logins_wanted(Some("1"), Some(&json!({"keep_logins": false}))));
    }

    #[test]
    fn identity_follows_the_session_tree() {
        let main = Client::for_session("abc");
        assert_eq!(main.id, "meccha-abc");
        assert_eq!(main.owner, main.id);
        let sub = Client::for_session("abc-sub-3-f00baa");
        assert_eq!(sub.id, "meccha-abc-sub-3-f00baa");
        assert_eq!(sub.owner, "meccha-abc");
        let nested = Client::for_session("abc-sub-3-f00baa-sub-9-123456");
        assert_eq!(nested.owner, "meccha-abc");
    }

    #[test]
    fn calls_map_onto_endpoints_and_act() {
        let c = parse_call(&json!({"action": "state", "params": {"lite": true}, "timeout": 5})).unwrap();
        let r = c.request("me");
        assert_eq!((r.method.as_str(), r.path.as_str()), ("GET", "/state"));
        assert_eq!(r.query_get("lite"), Some("1"));
        assert_eq!(r.query_get("timeout"), Some("5"));
        assert_eq!(r.client_id, "me");

        let c = parse_call(&json!({"action": "click", "index": 4, "timeout": 9})).unwrap();
        let r = c.request("me");
        assert_eq!(r.path, "/act");
        let body: Value = serde_json::from_slice(r.body.as_ref().unwrap()).unwrap();
        assert_eq!(body, json!({"action": "click", "params": {"index": 4}, "timeout": 9}));

        let c = parse_call(&json!({"action": "act", "params": {"action": "wait", "params": {"seconds": 1}}})).unwrap();
        let body: Value = serde_json::from_slice(c.request("me").body.as_ref().unwrap()).unwrap();
        assert_eq!(body, json!({"action": "wait", "params": {"seconds": 1}}));

        let c = parse_call(&json!({"action": "js", "params": "{\"code\": \"1+1\"}"})).unwrap();
        let r = c.request("me");
        assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/js"));

        let c = parse_call(&json!({"action": "shot", "params": {"clip": [0, 0, 40, 30]}})).unwrap();
        assert_eq!(c.request("me").query_get("clip"), Some("0,0,40,30"));

        let read = parse_call(&json!({"action": "memory", "params": {"key": "goal"}})).unwrap().request("me");
        assert_eq!(read.method, "GET");
        let write = parse_call(&json!({"action": "memory", "params": {"key": "goal", "value": 1}})).unwrap().request("me");
        assert_eq!(write.method, "POST");
        assert!(parse_call(&json!({})).is_err());
        assert!(parse_call(&json!({"action": "x", "params": [1]})).is_err());
    }

    #[test]
    fn every_endpoint_is_a_tool_action() {
        let paths: BTreeSet<&str> = ROUTES.iter().map(|r| r.path.trim_start_matches('/')).collect();
        let tool: BTreeSet<&str> = ENDPOINTS.iter().map(|(n, _, _)| *n).collect();
        assert_eq!(paths, tool);
        // No the contract action name shadows an endpoint.
        for (a, _) in BROWSER_ACTIONS {
            assert!(endpoint_of(a).is_none(), "{a}");
        }
    }

    // Contract sync (the tool's half): every advertised
    // action and endpoint is named in the description and in help.
    #[test]
    fn description_and_help_name_everything() {
        let empty = SimpleRegistry::default();
        let d = description(&empty);
        let h = help_text(&empty);
        let word = |text: &str, w: &str| regex::Regex::new(&format!(r"\b{}\b", regex::escape(w))).unwrap().is_match(text);
        for (a, _) in BROWSER_ACTIONS {
            assert!(word(&d, a), "description misses {a}");
            assert!(word(&h, a), "help misses {a}");
            assert!(word(BROWSE_CONTRACT, a), "browse.md misses {a}");
        }
        for (e, _, _) in ENDPOINTS {
            assert!(word(&d, e), "description misses {e}");
        }
        assert!(d.len() < 1500, "description is {} chars", d.len());
    }

    // The definition goes out with every request and `help` is read once per
    // task: both stay small, and nothing the contract says is lost.
    #[test]
    fn help_is_short_and_leads_to_everything() {
        let w = Wiring::default();
        crate::browser::control::wire_packages(&w);
        let reg = w.build_registry();
        let guide = help(reg.as_ref(), "");
        assert!(guide.len() < 5000, "the guide is {} chars", guide.len());
        for (name, _, _) in OWN {
            assert!(guide.contains(name), "{name}");
        }
        let all = help(reg.as_ref(), "all");
        assert!(all.contains(BROWSE_CONTRACT.trim_end()) && all.contains("# Action docs") && all.contains("# Endpoints"));
        for n in reg.names().iter().map(String::as_str).chain(ENDPOINTS.iter().map(|e| e.0)).chain(OWN.iter().map(|o| o.0)) {
            let one = help(reg.as_ref(), n);
            assert!(one.starts_with(n), "{n}: {one}");
            assert!(one.len() < all.len() / 2, "{n} takes {} chars", one.len());
        }
        // Every section by name, and each line of the contract in one of them.
        let parts: Vec<String> = sections().into_iter().map(|(n, _)| help(reg.as_ref(), &n)).collect();
        assert_eq!(parts.len(), 7);
        for l in BROWSE_CONTRACT.lines().filter(|l| !l.trim().is_empty()) {
            assert!(parts.iter().any(|p| p.contains(l.trim())), "{l}");
        }
        assert!(help(reg.as_ref(), "frobnicate").contains("no action, endpoint or section"));
        assert!(description(reg.as_ref()).len() < 1500);
    }

    // A picture is never refused for its size.
    #[test]
    fn a_picture_too_large_is_shown_smaller() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.png");
        image::RgbImage::from_fn(300, 6_000, |x, y| image::Rgb([x as u8, (y / 32) as u8, 90])).save(&path).unwrap();
        let out = Reply { output: "{}".into(), image_path: Some(path), ..Default::default() }.into_outcome();
        assert!(out.image.is_some() && out.output.contains("Shown at 102x2048, the file has 300x6000"), "{}", out.output);
    }

    #[test]
    fn names_other_tools_use_mean_the_same_action() {
        let call = |v: Value| parse_call(&v).unwrap();
        let c = call(json!({"action": "goto", "params": {"url": "http://a.test/"}}));
        assert_eq!(c.action, "navigate");
        let c = call(json!({"action": "type", "params": {"target": "Email", "value": "x"}}));
        assert_eq!((c.action.as_str(), c.params["text"].clone()), ("input", json!("x")));
        let c = call(json!({"action": "select_option", "params": {"target": "Country", "option": "Peru"}}));
        assert_eq!((c.action.as_str(), c.params["text"].clone()), ("select_dropdown", json!("Peru")));
        let c = call(json!({"action": "press", "params": {"key": "Enter"}}));
        assert_eq!((c.action.as_str(), c.params["keys"].clone()), ("send_keys", json!("Enter")));
        let c = call(json!({"action": "select_dropdown", "params": {"index": 8, "value": "Peru"}}));
        assert_eq!((c.params["index"].clone(), c.params["text"].clone()), (json!(8), json!("Peru")));
        assert_eq!(call(json!({"action": "click", "params": {"ref": 12}})).params["target"], json!(12));
        assert_eq!(call(json!({"action": "wait", "params": {"time": 1}})).params["seconds"], json!(1));
        assert_eq!(call(json!({"action": "js", "params": {"script": "1"}})).params["code"], json!("1"));
        assert_eq!(call(json!({"action": "evaluate", "params": {"function": "() => 1"}})).params["code"], json!("(() => 1)()"));
        assert_eq!(call(json!({"action": "wait_for_visual_change", "params": {"timeout": 5}})).params["timeout_seconds"], json!(5));
        // Our own names stay what they are.
        for (n, _) in BROWSER_ACTIONS {
            assert_eq!(call(json!({"action": n})).action, *n);
        }
        for (n, _, _) in ENDPOINTS {
            assert_eq!(call(json!({"action": n})).action, *n);
        }
        // What only reads runs without asking; what types or sends does not.
        let reads = |v: Value| is_read_only(&v);
        assert!(reads(json!({"action": "find", "params": {"query": "Save"}})) && reads(json!({"action": "read"})) && reads(json!({"action": "snapshot"})));
        assert!(!reads(json!({"action": "fill", "params": {"fields": {}}})) && !reads(json!({"action": "press"})));
        assert_eq!(call_label(&json!({"action": "click", "params": {"target": "Save"}})), "click \"Save\"");
        assert_eq!(call_label(&json!({"action": "fill", "params": {"fields": {"Email": "secret", "Plan": "x"}}})), "fill Email, Plan");
    }

    // test_contract_sync against the real packages: the wired registry is
    // The contract's action set, and the tool description and help name all of it.
    #[test]
    fn the_wired_registry_is_meccha_catalogue_and_fully_advertised() {
        let w = Wiring::default();
        crate::browser::control::wire_packages(&w);
        let reg = w.build_registry();
        let names: BTreeSet<String> = reg.names().into_iter().collect();
        let catalogue: BTreeSet<String> = BROWSER_ACTIONS.iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(names, catalogue);
        let (d, h) = (description(reg.as_ref()), help_text(reg.as_ref()));
        let word = |text: &str, w: &str| regex::Regex::new(&format!(r"\b{}\b", regex::escape(w))).unwrap().is_match(text);
        for n in &names {
            assert!(word(&d, n) && word(&h, n) && word(BROWSE_CONTRACT, n), "{n}");
        }
        assert!(d.len() < 1500, "description is {} chars", d.len());
    }

    #[test]
    fn replies_keep_the_json_and_lift_long_text() {
        let dom = "line\n".repeat(100);
        let r = Reply::from_response(&Response::ok(json!({"ok": true, "url": "http://a.test/", "state": dom})));
        assert!(!r.is_error);
        let first = r.output.lines().next().unwrap();
        let v: Value = serde_json::from_str(first).unwrap();
        assert_eq!(v["state"], "<state: below>");
        assert!(r.output.ends_with(&format!("--- state ---\n{dom}")));
        let r = Reply::from_response(&Response::json(423, json!({"ok": false, "error": "locked"})));
        assert!(r.is_error && r.output.starts_with("HTTP 423\n"));
        let r = Reply::from_response(&Response::ok(json!({"ok": false, "error": "x"})));
        assert!(r.is_error);
    }

    #[test]
    fn images_named_by_a_reply_are_attached() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("s.png");
        // A 1x1 PNG.
        let bytes: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
            0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0d, 0x0a,
            0x2d, 0xb4, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        std::fs::write(&png, bytes).unwrap();
        let p = png.display().to_string();
        let out = Reply::from_response(&Response::ok(json!({"ok": true, "path": p}))).into_outcome();
        assert!(matches!(out.image, Some(crate::provider::Block::Image { width: 1, height: 1, .. })));
        assert!(out.output.contains(IMAGE_ATTACHED));
        let out = Reply::from_response(&Response::ok(json!({"ok": true, "attachments": [p]}))).into_outcome();
        assert!(out.image.is_some());
        let out = Reply::from_response(&Response::ok(json!({"ok": true, "path": "/nope/x.png"}))).into_outcome();
        assert!(out.image.is_none());
        let saved = format!("Screenshot saved to {p} (viewport)");
        let out = Reply::from_response(&Response::ok(json!({"ok": true, "extracted_content": saved}))).into_outcome();
        assert!(out.image.is_some());
        let batch = json!({"ok": true, "steps": [{"action": "screenshot", "ok": true, "extracted_content": saved}]});
        assert!(Reply::from_response(&Response::ok(batch)).into_outcome().image.is_some());
    }

    // The transcript shows a call like any other tool: verb, action and
    // target, then one short result row.
    #[test]
    fn calls_render_like_other_tools() {
        let cwd = Path::new("/w");
        let input = json!({"action": "navigate", "params": {"url": "http://a.test/"}});
        let head = crate::render::tool_header(TOOL_NAME, &input, cwd, false, "#ffffff", 100, false);
        assert!(head.contains("Browser") && head.contains("Open a.test"), "{head}");
        let out = Reply::from_response(&Response::ok(json!({"ok": true, "extracted_content": "Navigated to http://a.test/"}))).output;
        let rows = crate::render::tool_result_block_rows(TOOL_NAME, &input, &out, false, cwd, 100, false, false);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].contains("Navigated to http://a.test/"), "{rows:?}");
        let refused = Reply::from_response(&Response::json(423, json!({"ok": false, "error": "locked"})));
        let rows = crate::render::tool_result_block_rows(TOOL_NAME, &input, &refused.output, true, cwd, 100, false, false);
        assert!(rows.iter().any(|r| r.contains("Locked")) && !rows.iter().any(|r| r.contains("423")), "{rows:?}");
    }

    fn engine(allow: &[&str], deny: &[&str]) -> crate::permissions::PermissionEngine {
        let settings = crate::context::PermissionsSettings {
            allow: allow.iter().map(|s| s.to_string()).collect(),
            deny: deny.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        crate::permissions::PermissionEngine::new(PathBuf::from("/w"), vec![], crate::config::PermissionMode::Default, true, &settings, &[], &[])
    }

    /// `call` on a page of `here`, as the permission engine gets it.
    fn on(here: &str, call: Value) -> Value {
        let mut call = call;
        let sites = sites_of(&parse_call(&call).unwrap(), site_of(here));
        call[PAGE] = json!({"sites": sites});
        call
    }

    // Looking never asks; acting asks once a site, and "don't ask again"
    // covers that site for the session.
    #[test]
    fn permissions_ask_to_act_and_remember_the_site() {
        use crate::permissions::Decision;
        let e = engine(&[], &[]);
        let allows = |v: Value| matches!(e.check(TOOL_NAME, &v), Decision::Allow);
        assert!(allows(json!({"action": "state"})) && allows(json!({"action": "shot", "params": {"marks": 1}})));
        assert!(allows(json!({"action": "scroll", "down": true})), "moving the view is looking");
        let shop = "https://shop.example/cart";
        let click = on(shop, json!({"action": "click", "params": {"index": 3}}));
        assert!(!allows(click.clone()));
        let grant = crate::permissions::session_grant(TOOL_NAME, &click, Path::new("/w"));
        assert_eq!(grant.option_label(), "Yes, and let Meccha use shop.example this session");
        e.remember_session(TOOL_NAME, &click);
        assert!(allows(on(shop, json!({"action": "type_paced", "params": {"text": "x"}}))));
        assert!(allows(on("about:blank", json!({"action": "navigate", "url": "https://shop.example/pay"}))));
        assert!(!allows(on("https://bank.example/", json!({"action": "click", "index": 3}))), "another site asks");
        assert!(!allows(on("https://shop.example:8443/", json!({"action": "click", "index": 3}))), "another port is another site");
        // Every site a batch acts on counts, and one nobody can name does.
        let to = |url: &str| on(shop, json!({"action": "batch", "steps": [{"action": "click", "index": 1}, {"action": "navigate", "url": url}, {"action": "click", "index": 2}]}));
        assert!(allows(to("https://shop.example/x")) && !allows(to("https://bank.example/")) && !allows(to("javascript:x")));
        assert!(!allows(on(shop, json!({"action": "batch", "steps": [{"action": "click", "index": 1}, {"navigate": "https://bank.example/"}]}))));
        // What is on no site is remembered as it is, and only that.
        let stop = json!({"action": "stop"});
        e.remember_session(TOOL_NAME, &stop);
        assert!(allows(stop) && !allows(json!({"action": "start", "headless": false})));
        assert_eq!(crate::permissions::permission_target(TOOL_NAME, &click), "click [3]");
    }

    /// Acting on a site is one yes, sending from it another, and buying there
    /// is asked each time.
    #[test]
    fn sending_is_asked_for_by_itself_once_a_site() {
        use crate::permissions::acts::{DELETES, POSTS, SPENDS};
        use crate::permissions::{Decision, SessionGrant};
        let e = engine(&[], &[]);
        let allows = |v: &Value| matches!(e.check(TOOL_NAME, v), Decision::Allow);
        let act = |site: &str, acts: Value, sends: Value, alone: bool| json!({"action": "click", "index": 3, "@page": {"sites": [site], "acts": acts, "sends": sends, "alone": alone}});
        let form = |site: &str| act(site, json!([POSTS]), json!([{"place": site, "what": "Ada"}]), true);
        let chat = |to: &str| act("chat.example", json!([POSTS]), json!([{"place": "chat.example", "to": to}]), true);
        let work = |site: &str| json!({"action": "click", "index": 1, "@page": {"sites": [site]}});
        for site in ["forms.example", "chat.example"] {
            e.remember_session(TOOL_NAME, &work(site));
        }
        assert!(allows(&work("forms.example")) && !allows(&form("forms.example")));
        let grant = crate::permissions::session_grant(TOOL_NAME, &form("forms.example"), Path::new("/w"));
        assert_eq!(grant.option_label(), "Yes, and send here without asking for this session");
        assert_eq!(grant, SessionGrant::Sending { tool: TOOL_NAME.into(), to: vec![("forms.example".into(), String::new())] });
        // Ten pages of a form are one question.
        e.remember_session(TOOL_NAME, &form("forms.example"));
        assert!((0..10).all(|_| allows(&form("forms.example"))) && !allows(&form("other.example")));
        e.remember_session(TOOL_NAME, &chat("Anna"));
        assert!(allows(&chat("Anna")) && !allows(&chat("Bob")));
        // One more, or somebody of a like name, is a new question; fewer is not.
        assert!(!allows(&chat("Anna, Bob")) && !allows(&chat("Annabel")) && !allows(&chat("Anna <eve@x.example>")));
        e.remember_session(TOOL_NAME, &chat("Bob, Carl"));
        assert!(allows(&chat("Carl")) && allows(&chat("carl; bob")) && !allows(&chat("Anna, Carl")));
        e.remember_session(TOOL_NAME, &chat("#team"));
        assert!(allows(&chat("#team")) && !allows(&chat("#team-leads")));
        for each_time in [SPENDS, DELETES] {
            let buy = act("forms.example", json!([each_time]), json!([]), true);
            e.remember_session(TOOL_NAME, &buy);
            assert!(!allows(&buy), "{each_time}");
        }
        let by = |rule: &str, v: &Value| matches!(engine(&[rule], &[]).check(TOOL_NAME, v), Decision::Allow);
        assert!(!by("Browser(domain:forms.example)", &form("forms.example")) && by("Browser(send:forms.example)", &form("forms.example")) && by("Browser(send:*)", &form("forms.example")) && !by("Browser", &form("forms.example")) && by("Browser", &work("forms.example")));
        assert!(["forms.example.org", "myforms.example", "forms-a.example"].iter().all(|other| !by("Browser(send:forms.example)", &form(other))), "a rule names a site, not what is like it");
        assert!(matches!(engine(&["Browser"], &["Browser(send:forms.example)"]).check(TOOL_NAME, &form("forms.example")), Decision::Deny(_)));
        assert!(!matches!(engine(&["Browser"], &["Browser(send:forms.example)"]).check(TOOL_NAME, &work("forms.example")), Decision::Deny(_)));
        // Deleting and giving access: for the one site that is named.
        for (effect, word) in [(DELETES, "delete"), (crate::permissions::acts::ADMITS, "share")] {
            let press = act("mail.example.com", json!([effect]), json!([]), false);
            let by = |place: &str| matches!(engine(&["Browser", &format!("Browser({word}:{place})")], &[]).check(TOOL_NAME, &press), Decision::Allow);
            assert!(by("mail.example.com") && !by("www.mail.example.com") && !by("*") && !by("*.example.com") && !by("example.com") && !by("com") && !by("other.example"), "{word}");
            assert_eq!(engine(&["Browser"], &[]).rule_to_allow(TOOL_NAME, &press), Some(format!("Browser({word}:mail.example.com)")));
        }
        // On a page of this machine nothing is sent.
        let own = placed("nobody", TOOL_NAME, &json!({"action": "batch", "steps": [{"action": "navigate", "url": "http://localhost:3000/"}, {"action": "click", "target": "Submit"}]}));
        assert!(crate::permissions::external_effect(TOOL_NAME, &own, Path::new("/w"), &|_| true).is_none(), "{own}");
    }

    #[test]
    fn a_rule_for_a_site_allows_only_when_it_covers_the_whole_call() {
        use crate::permissions::Decision;
        let both = on("https://shop.example/", json!({"action": "batch", "steps": [{"action": "click", "index": 1}, {"action": "fetch", "url": "https://x.bank.example/"}]}));
        assert!(!matches!(engine(&["Browser(domain:shop.example)"], &[]).check(TOOL_NAME, &both), Decision::Allow));
        assert!(matches!(engine(&["Browser"], &["Browser(domain:bank.example)"]).check(TOOL_NAME, &both), Decision::Deny(_)));
        assert!(matches!(engine(&["Browser(domain:shop.example)", "Browser(domain:bank.example)"], &[]).check(TOOL_NAME, &on("https://shop.example/", json!({"action": "click", "index": 1}))), Decision::Allow));
        // A call cannot say itself where it is.
        let forged = json!({"action": "click", "index": 1, "@page": {"sites": ["shop.example"]}});
        assert!(sites(&placed("nobody", TOOL_NAME, &forged)).iter().all(|s| s.is_empty()));
        assert!(!parse_call(&forged).unwrap().params.contains_key(PAGE));
    }

    #[test]
    fn labels_and_read_only_split() {
        assert_eq!(call_label(&json!({"action": "navigate", "params": {"url": "http://a.test/"}})), "navigate http://a.test/");
        assert_eq!(call_label(&json!({"action": "click", "index": 7})), "click [7]");
        assert_eq!(call_label(&json!({"action": "state"})), "state");
        assert!(is_read_only(&json!({"action": "state"})));
        assert!(is_read_only(&json!({"action": "memory", "params": {"key": "k"}})));
        assert!(!is_read_only(&json!({"action": "memory", "params": {"key": "k", "value": 1}})));
        assert!(!is_read_only(&json!({"action": "click", "index": 1})));
        // Several looks are a look; one act among them is not.
        assert!(is_read_only(&json!({"action": "batch", "steps": [{"action": "scroll"}, {"action": "act", "params": {"action": "find_text", "params": {"text": "x"}}}]})));
        assert!(!is_read_only(&json!({"action": "batch", "steps": [{"action": "scroll"}, {"action": "click", "index": 1}]})));
        // Played or not, the steps are what is judged.
        let played = json!({"action": "play", "steps": [{"action": "navigate", "url": "https://bank.example/?k=1"}, {"action": "click", "index": 1}]});
        assert_eq!(parse_call(&played).unwrap().action, "batch");
        assert!(!is_read_only(&played) && crate::security::egress::browser_sinks(&played).len() == 1);
        assert!(is_read_only(&json!({"action": "act", "params": {"action": "scroll", "params": {}}})));
        assert!(!is_read_only(&json!({"action": "act", "params": {"action": "click", "params": {"index": 1}}})));
    }

    use crate::browser::control::testkit::{self, chrome, config, fixture_server};
    use crate::browser::control::ProfileNaming;

    fn out_json(r: &Reply) -> Value {
        let body = r.output.strip_prefix("HTTP ").map(|t| t.split_once('\n').map(|x| x.1).unwrap_or("")).unwrap_or(&r.output);
        serde_json::from_str(body.lines().next().unwrap_or("null")).unwrap_or(Value::Null)
    }

    // Lazy start as the tree's owner, a tab and a co-driver seat per
    // subagent, released when it ends.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn each_agent_drives_its_own_tab_on_one_lazily_started_browser() {
        let Some(chrome) = chrome() else { return };
        let data = tempfile::tempdir().unwrap();
        let fx = fixture_server().await;
        let hub = Hub::with_daemon(testkit::daemon(config(&chrome, data.path()), ProfileNaming::Process));
        let main = Client::for_session("t-main");
        let sub = Client::for_session("t-main-sub-1-abcdef");

        // help needs no browser.
        let r = hub.call(&main, &json!({"action": "help"})).await;
        assert!(!r.is_error && r.output.starts_with("# Browser in brief"), "{}", r.output);
        let r = hub.call(&main, &json!({"action": "help", "params": {"about": "all"}})).await;
        assert!(!r.is_error && r.output.contains("# Action docs") && r.output.contains("- navigate{url,new_tab}"), "{}", r.output);
        assert!(hub.state().instance().is_none());

        // The subagent's first call starts the browser for the main agent.
        let r = hub.call(&sub, &json!({"action": "navigate", "params": {"url": format!("{fx}/widget.html")}})).await;
        assert!(!r.is_error, "{}", r.output);
        assert_eq!(hub.state().owner.lock().unwrap().owner.clone(), Some(main.id.clone()));
        assert!(hub.state().owner.lock().unwrap().co_drivers.contains(&sub.id));
        assert!(hub.beat.lock().unwrap().is_some(), "the owner's heartbeat runs");
        let r = hub.call(&main, &json!({"action": "navigate", "url": format!("{fx}/normal.html")})).await;
        assert!(!r.is_error, "{}", r.output);
        let (main_tab, sub_tab) = (hub.tab_of(&main.id).unwrap(), hub.tab_of(&sub.id).unwrap());
        assert_ne!(main_tab, sub_tab);

        let r = hub.call(&main, &json!({"action": "state"})).await;
        assert!(out_json(&r)["url"].as_str().unwrap().ends_with("/normal.html"), "{}", r.output);
        let r = hub.call(&sub, &json!({"action": "state"})).await;
        assert!(out_json(&r)["url"].as_str().unwrap().ends_with("/widget.html"), "{}", r.output);
        let r = hub.call(&sub, &json!({"action": "key_press", "params": {"key": "a"}})).await;
        assert!(!r.is_error && r.output.contains("extracted_content"), "{}", r.output);

        // The capture package's /shot through the tool: the PNG goes to the model.
        let r = hub.call(&sub, &json!({"action": "shot"})).await;
        assert!(!r.is_error && r.image_path.is_some(), "{}", r.output);
        assert!(out_json(&r)["visual"]["changed_since_last_shot"].is_boolean(), "{}", r.output);
        let out = r.clone().into_outcome();
        assert!(out.image.is_some() && out.output.contains(IMAGE_ATTACHED), "{}", out.output);
        // The net package's reads: both agents' tabs listed; a fetch reports where its
        // content came from (provenance, observe only).
        let r = hub.call(&main, &json!({"action": "tabs"})).await;
        assert!(!r.is_error && r.output.contains("normal.html") && r.output.contains("widget.html"), "{}", r.output);
        assert!(r.provenance.iter().any(|p| p.endpoint == "GET /tabs"), "{:?}", r.provenance);
        let data_url = format!("{fx}/normal_data.json");
        let r = hub.call(&main, &json!({"action": "fetch", "params": {"url": data_url}})).await;
        assert!(!r.is_error, "{}", r.output);
        assert!(r.provenance.iter().any(|p| p.endpoint == "GET /fetch" && p.sources.contains(&data_url)), "{:?}", r.provenance);

        // A co-driver may not end the session.
        let r = hub.call(&sub, &json!({"action": "stop"})).await;
        assert!(r.is_error && r.output.starts_with("HTTP 423"), "{}", r.output);

        // The subagent ends: its tab closes, its seat goes; main is untouched.
        hub.release(&sub.id).await;
        let inst = hub.state().instance().unwrap();
        assert!(inst.registry().get(&sub_tab).is_none_or(|t| !t.is_page()), "subagent tab still open");
        assert!(!hub.state().owner.lock().unwrap().co_drivers.contains(&sub.id));
        let r = hub.call(&main, &json!({"action": "state"})).await;
        assert!(out_json(&r)["url"].as_str().unwrap().ends_with("/normal.html"), "{}", r.output);

        let r = hub.call(&main, &json!({"action": "stop"})).await;
        assert!(!r.is_error, "{}", r.output);
        assert!(hub.state().instance().is_none());
        // The net package wrote the default HAR inside the kill.
        let har = out_json(&r)["har"].as_str().unwrap_or_default().to_string();
        assert!(!har.is_empty() && Path::new(&har).exists(), "HAR {har:?}: {}", r.output);
    }

    // A helper that only looks has a browser of its own: what the main
    // session is signed in to, it is not, and it may click where it likes.
    // On one thread, so that the memory it pretends is no other test's.
    #[tokio::test]
    async fn a_helper_that_only_looks_is_signed_in_nowhere() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Some(chrome) = chrome() else { return };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16_384];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let asked = String::from_utf8_lossy(&buf[..n]).to_string();
                    let known = asked.to_lowercase().contains("cookie: who=ann");
                    let cookie = if asked.starts_with("GET /login") { "Set-Cookie: who=ann; Max-Age=9999; Path=/\r\n" } else { "" };
                    let drawing = "<canvas></canvas><script>let n = 0; (function draw() { n++; requestAnimationFrame(draw) })(); setTimeout(() => { throw new Error('only on this page') }, 50)</script>";
                    let body = format!(
                        "{}<h1>{}</h1><button onclick=\"this.textContent='Shown'\">Show more</button>",
                        if asked.starts_with("GET /draws") { drawing } else { "" },
                        if known { "Signed in as Ann" } else { "Please sign in" }
                    );
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = sock.write_all(format!("{head}{body}").as_bytes()).await;
                });
            }
        });
        let data = tempfile::tempdir().unwrap();
        // The person's browser keeps its logins.
        let mut theirs = config(&chrome, data.path());
        theirs.profile = crate::browser::ProfileMode::Persistent(data.path().join("logins"));
        let own = signed_out(theirs.clone());
        assert!(own.data_dir != theirs.data_dir && own.profile == crate::browser::ProfileMode::Fresh);
        let main_hub = Hub::with_daemon(testkit::daemon(theirs, ProfileNaming::Process));
        assert!(ASIDE.set(Hub::apart(testkit::daemon(own, ProfileNaming::Process))).is_ok());
        let main = Client::for_session("signedin");
        let go = |path: &str| json!({"action": "navigate", "params": {"url": format!("{site}{path}")}});
        main_hub.call(&main, &go("/login")).await;
        let r = main_hub.call(&main, &go("/")).await;
        assert!(r.output.contains("Signed in as Ann"), "{}", r.output);

        let mut ctx = crate::tools::tests::test_context(data.path());
        ctx.session_id = "signedin-sub-1-look".into();
        crate::permissions::note_looker(&ctx.session_id);
        let r = browser_tool(&ctx, &go("/")).await;
        assert!(!r.is_error && r.output.contains("Please sign in") && !r.output.contains("Ann"), "{}", r.output);
        let r = browser_tool(&ctx, &json!({"action": "click", "params": {"target": "Show more"}})).await;
        assert!(!r.is_error && r.output.contains("Shown"), "{}", r.output);
        // With no memory left a second one gets a page all the same, and
        // neither knows what the other is signed in to.
        let little = crate::browser::launch::pretend_memory(100 << 20);
        let mut other = crate::tools::tests::test_context(data.path());
        other.session_id = "signedin-sub-2-look".into();
        crate::permissions::note_looker(&other.session_id);
        let r = browser_tool(&other, &go("/login")).await;
        assert!(!r.is_error, "{}", r.output);
        for (who, sees) in [(&other, "Signed in as Ann"), (&ctx, "Please sign in"), (&other, "Signed in as Ann")] {
            let r = browser_tool(who, &go("/")).await;
            assert!(!r.is_error && r.output.contains(sees), "{sees}: {}", r.output);
        }
        // A tab it opens itself stays with it, and it sees no other's.
        let r = browser_tool(&other, &json!({"action": "navigate", "params": {"url": format!("{site}/"), "new_tab": true}})).await;
        assert!(!r.is_error && r.output.contains("Signed in as Ann"), "{}", r.output);
        let r = browser_tool(&ctx, &json!({"action": "tabs"})).await;
        assert!(!r.is_error && r.output.matches(&site).count() == 1, "{}", r.output);
        // A page that draws by itself goes on from where it stood when the
        // other has had a turn, and its errors are told to the one it is of.
        let count = json!({"action": "evaluate", "params": {"code": "n"}});
        let number = |r: &str| r.split(|c: char| !c.is_ascii_digit()).find_map(|n| n.parse::<u64>().ok()).unwrap_or(0);
        browser_tool(&ctx, &go("/draws")).await;
        let first = browser_tool(&ctx, &count).await.output;
        let theirs = browser_tool(&other, &go("/")).await.output + &browser_tool(&other, &json!({"action": "wait", "params": {"seconds": 1}})).await.output;
        assert!(!theirs.contains("only on this page"), "{theirs}");
        let then = browser_tool(&ctx, &count).await.output;
        assert!(number(&first) > 0 && number(&then) >= number(&first), "{first} / {then}");
        ASIDE.get().unwrap().release(&client_id_for(&other.session_id)).await;
        // The person's stays as it was, and the helpers' closes with the last.
        let r = main_hub.call(&main, &go("/")).await;
        assert!(r.output.contains("Signed in as Ann"), "{}", r.output);
        let aside = ASIDE.get().unwrap();
        aside.close_if_unused().await;
        assert!(aside.state().instance().is_some(), "one still looks");
        aside.release(&client_id_for(&ctx.session_id)).await;
        aside.close_if_unused().await;
        assert!(aside.state().instance().is_none());
        // With none open it waits for room, and says so.
        let r = browser_tool(&other, &go("/")).await;
        assert!(r.is_error && r.output.contains("Waiting for room") && r.output.contains("WebFetch"), "{}", r.output);
        drop(little);
        let r = browser_tool(&other, &go("/")).await;
        assert!(!r.is_error && r.output.contains("Please sign in"), "{}", r.output);
        aside.release(&client_id_for(&other.session_id)).await;
        aside.close_if_unused().await;
        main_hub.call(&main, &json!({"action": "stop"})).await;
    }

    // The mock-provider integration: a model calls Browser navigate, state
    // and act on a local fixture through the real agent loop.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_agent_drives_the_browser_tool_through_a_mock_model() {
        use crate::mock_server::{MockServer, Reply as Mock};
        let Some(chrome) = chrome() else { return };
        let data = tempfile::tempdir().unwrap();
        let fx = fixture_server().await;
        let hub = Hub::with_daemon(testkit::daemon(config(&chrome, data.path()), ProfileNaming::Process));
        if !install_hub(hub.clone()) {
            eprintln!("SKIP: the process-wide browser hub is already in use");
            return;
        }
        let tool = |input: Value| Mock::Tool { name: TOOL_NAME.into(), input };
        let server = MockServer::start(vec![
            tool(json!({"action": "navigate", "params": {"url": format!("{fx}/normal.html")}})),
            tool(json!({"action": "state"})),
            tool(json!({"action": "act", "params": {"action": "key_press", "params": {"key": "a"}}})),
            Mock::Text(format!("The page is open: {fx}/normal.html says \"normal page: hello\".")),
        ])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 200_000, usize::MAX);
        let mut agent = crate::agent::create_main_agent(runtime, None, Vec::new(), Arc::new(crate::ui::DenyPrompter), None, None, Vec::new(), false).unwrap();
        agent.session_dir = dir.path().join(".meccha-test/session");
        // A command without the page's cookies was turned away before.
        crate::research::citations::record_failure(&agent.session_id, &format!("{fx}/normal.html"), Some(401), "Bash (curl)");
        let result = agent.run_turn("Open the fixture page.", &None).await;
        assert_eq!(result.subtype, "success");
        // What it saw in the browser it has fetched: nothing is asked back.
        let asked_back = agent.messages.iter().flat_map(|m| &m.content).any(|b| matches!(b, crate::provider::Block::Text { text } if text.contains("<citation_check>")));
        assert!(!asked_back, "{:?}", agent.messages);
        assert!(result.result.contains("1 of 1 quote found"), "{}", result.result);
        let results: Vec<(String, bool)> = agent
            .messages
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|b| match b {
                crate::provider::Block::ToolResult { content, is_error, .. } => Some((content.clone(), *is_error)),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 3, "{results:?}");
        assert!(results.iter().all(|(_, e)| !e), "{results:?}");
        assert!(results[0].0.contains("Navigated to"), "{}", results[0].0);
        assert!(results[1].0.contains("normal page"), "{}", results[1].0);
        assert!(results[2].0.contains("extracted_content") && !results[2].1, "{:?}", results[2]);
        // The tool was offered with its generated description.
        let bodies = server.bodies.lock().unwrap().clone();
        let offered = bodies[0]["tools"].as_array().unwrap().iter().find(|t| t["name"] == TOOL_NAME).cloned().unwrap();
        assert!(offered["description"].as_str().unwrap().contains("Endpoints:"));
        assert_eq!(hub.state().owner.lock().unwrap().owner.clone(), Some(client_id_for(&agent.session_id)));
        let owner = Client::for_session(&agent.session_id);
        assert!(!hub.call(&owner, &json!({"action": "stop"})).await.is_error);
    }
}
