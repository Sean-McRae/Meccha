//! The Meccha `Browser` tool: one tool whose `action` is an
//! endpoint or action name with its params, answered through the same
//! [`Daemon`] router the optional loopback listener serves.
//!
//! - One browser per Meccha process ([`Browser::global`]), launched on the
//!   first call that needs it and killed at process exit by the core.
//! - Client identity: every agent is a contract client id (`meccha-<session
//!   id>`). The root agent of a session tree owns the browser; a subagent is
//!   admitted as a co-driver (it may drive, never end the session) and gets
//!   a tab of its own, closed when it finishes ([`release_client`]).
//! - Output: the endpoint's JSON as the contract returns it, large multi-line text
//!   fields (the indexed DOM) printed raw below it; a screenshot, diff
//!   heatmap or saved image goes to the model as a picture.

use crate::browser::control::docs::{stream_op_doc, BROWSE_CONTRACT, GUIDE, STREAM_OPS};
use crate::browser::control::lock::{heartbeat_interval_s, owner_lock_middleware};
use crate::browser::control::act::{action_docs, registry};
use crate::browser::control::{ActionRegistry, ControlState, Daemon, Wiring};
use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::{Body, Request, Response, ROUTES};
use crate::browser::net::{self, Provenance};
use crate::pilot::OWN;
use crate::browser::session::Browser;
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub const TOOL_NAME: &str = "Browser";

/// Endpoints that answer without a browser (everything else starts one).
const NO_SESSION_NEEDED: &[&str] = &["help", "start", "stop", "memory", "history", "observer_note", "heartbeat", "handoff"];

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
    ("batch", "steps,fast"),
    ("navigate", "url,new_tab"),
    ("go_back", ""),
    ("switch", "tab_id"),
    ("close", "tab_id"),
    ("wait", "seconds"),
    ("scroll", "down,pages"),
    ("screenshot", "file_name"),
    ("save_as_pdf", ""),
    ("done", "text,success"),
    ("search", "query"),
    ("click", "index | frame_id,selector"),
    ("input", "index,text,clear | frame_id,selector"),
    ("send_keys", "keys"),
    ("upload_file", "index,path"),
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
    ("viewport_size", ""),
    ("mouse_move", "x,y"),
    ("mouse_click", "x,y,button,clicks"),
    ("mouse_down", "x,y,button"),
    ("mouse_up", "x,y,button"),
    ("mouse_hold", "x,y,index,seconds,button"),
    ("mouse_drag", "x1,y1,x2,y2"),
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
];

/// Each endpoint in tool wording: (tool action, its params, what it does).
pub const ENDPOINTS: &[(&str, &str, &str)] = &[
    ("state", "lite?", "url/title/indexed DOM ([index] targets for click/input, cross-origin frames included), memory_keys, loop + visual signals; lite:1 = fast visible-element boxes of the main frame"),
    ("shot", "clip?,clip_index?,scale?,marks?,fresh?,quality?", "screenshot (shown to you) -> {path, visual, frame}; marks:1 draws [index] labels"),
    ("decode", "clip?,clip_index?", "QR/barcode/datamatrix decode of the viewport or a region"),
    ("diff", "shot_a,shot_b,threshold?,min_area?", "changed regions between two screenshots + a heatmap image"),
    ("align", "img_a,img_b,y0?,x_min?,x_max?", "x offset where image B best matches inside image A (slider/jigsaw)"),
    ("js", "code,frame_id?|target_id?", "evaluate JS with the return value back (isolated world; DOM yes, page globals no)"),
    ("frames", "", "every frame incl. cross-origin, with frame_id"),
    ("focus", "", "which element/frame has keyboard focus"),
    ("tabs", "", "open tabs with ids/urls/titles"),
    ("apis", "", "XHR/fetch calls the page made (HAR), plus failed ones"),
    ("downloads", "", "files the browser downloaded, with paths"),
    ("console", "", "console output and uncaught exceptions from the page"),
    ("fetch", "url", "GET a URL with the session cookies; the tab never moves"),
    ("stream", "op,...", "low-latency ops on the live frame (see stream ops)"),
    ("screencast", "", "WebSocket-only live view for a dashboard (not for agents)"),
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
        let state = DaemonState::new(Browser::global());
        wire(&state.ext::<Wiring>());
        Hub::new(state)
    })
    .clone()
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
            turn: tokio::sync::Mutex::new(()),
            beat: Mutex::new(None),
            provenance,
        })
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

    /// POST /start as the owner when no session exists.
    async fn ensure_session(self: &Arc<Self>, client: &Client) -> Result<(), Response> {
        if self.state().instance().is_some() {
            return Ok(());
        }
        let resp = self.send(Request::post("/start", json!({})).with_client(&client.owner)).await;
        if resp.status != 200 {
            return Err(resp);
        }
        self.after_start();
        Ok(())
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
        let Some(owner) = owner else {
            return;
        };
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
            if let Some(t) = inst.focused_target() {
                self.set_tab(&client.id, t);
            }
            return Ok(());
        }
        match inst.new_page(None).await {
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
        let call = match parse_call(input) {
            Ok(c) => c,
            Err(e) => return Reply::error(e),
        };
        if call.action == "help" {
            let about = ["about", "topic", "name", "action"].iter().find_map(|k| call.params.get(*k).and_then(Value::as_str)).unwrap_or("");
            return Reply::text(help(registry(self.state()).as_ref(), about));
        }
        let _turn = self.turn.lock().await;
        self.provenance.lock().unwrap().clear();
        let had_session = self.state().instance().is_some();
        if !NO_SESSION_NEEDED.contains(&call.action.as_str()) {
            if let Err(r) = self.ensure_session(client).await {
                return Reply::from_response(&r);
            }
        }
        if self.state().instance().is_some() && call.action != "start" {
            if let Some(r) = self.admit(client).await {
                return Reply::from_response(&r);
            }
            if let Err(r) = self.focus_tab(client).await {
                return Reply::from_response(&r);
            }
        }
        // With no session the tree's owner starts it; with one, the caller
        // speaks for itself (a co-driver may not restart or end it).
        let speaker = if call.action == "start" && !had_session { client.owner.clone() } else { client.id.clone() };
        if crate::pilot::handles(&call) {
            let mut reply = crate::pilot::run(&self.daemon, &speaker, &call).await;
            self.keep_tab(&client.id);
            reply.provenance = std::mem::take(&mut *self.provenance.lock().unwrap());
            return reply;
        }
        let resp = match call.action.as_str() {
            "stream" => self.stream_op(&speaker, &call).await,
            _ => self.send(call.request(&speaker)).await,
        };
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
        let mut reply = Reply::from_response(&resp);
        reply.provenance = std::mem::take(&mut *self.provenance.lock().unwrap());
        reply
    }

    /// `switch`, `navigate{new_tab}` and popups move this client's tab.
    fn keep_tab(&self, client: &str) {
        if self.tab_of(client).is_some() {
            if let Some(t) = self.state().instance().and_then(|i| i.focused_target()) {
                self.set_tab(client, t);
            }
        }
    }

    /// `stream` in-process: the stream package's op handler behind the
    /// owner lock, else whatever GET /stream answers.
    async fn stream_op(&self, client: &str, call: &Call) -> Response {
        let probe = Request::get("/stream").with_client(client);
        if let Some(refused) = owner_lock_middleware(self.state(), &probe) {
            return refused;
        }
        match self.state().ext::<Wiring>().stream_op() {
            Some(op) => {
                let reply = op(self.state().clone(), client.to_string(), Value::Object(call.params.clone())).await;
                Response::ok(reply)
            }
            None => self.send(call.request(client)).await,
        }
    }

    /// A subagent finished: close its tab and revoke its co-driver seat.
    pub async fn release(&self, client_id: &str) {
        let _turn = self.turn.lock().await;
        let mine = self.tabs.lock().unwrap().remove(client_id);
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
        let is_co = self.state().owner.lock().unwrap().co_drivers.contains(client_id);
        if let (true, Some(owner)) = (is_co, owner) {
            let _ = self
                .send(Request::post("/handoff", json!({"to": client_id, "co": true, "remove": true})).with_client(&owner))
                .await;
        }
    }

    /// Whether this client has a tab or a co-driver seat here.
    pub fn knows(&self, client_id: &str) -> bool {
        self.tabs.lock().unwrap().contains_key(client_id) || self.state().owner.lock().unwrap().co_drivers.contains(client_id)
    }
}

/// An agent session ended (finished, stopped or interrupted): release its
/// tab. A no-op for agents that never used the browser.
pub fn release_client(session_id: &str) {
    let Some(hub) = HUB.get().cloned() else {
        return;
    };
    let id = client_id_for(session_id);
    if !hub.knows(&id) {
        return;
    }
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        rt.spawn(async move { hub.release(&id).await });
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
        if !matches!(k.as_str(), "action" | "params" | "timeout") {
            params.entry(k).or_insert(v);
        }
    }
    let action = usual_name(&action, &mut params);
    Ok(Call {
        action,
        params,
        timeout: input.get("timeout").filter(|v| !v.is_null()).cloned(),
    })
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
        other => other,
    };
    match known {
        "send_keys" => rename(params, "key", "keys"),
        // `keys` may be several: that is send_keys' to press.
        "key_press" if params.contains_key("keys") && !params.contains_key("key") => return "send_keys".into(),
        "input" => rename(params, "value", "text"),
        "select_dropdown" => {
            rename(params, "option", "text");
            rename(params, "value", "text");
        }
        "wait" => {
            rename(params, "text", "for");
            rename(params, "time", "seconds");
        }
        "js" | "evaluate" => {
            rename(params, "script", "code");
            rename(params, "js", "code");
            rename(params, "expression", "code");
        }
        _ => {}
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
                output: format!("{status}{}", render_json(v)),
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
            match image_block(&p) {
                Ok(block) => {
                    out.output.push_str("\n\n");
                    out.output.push_str(IMAGE_ATTACHED);
                    out.image = Some(block);
                }
                Err(why) => out.output.push_str(&format!("\n\n({why})")),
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
    let re = RE.get_or_init(|| regex::Regex::new(r#"(?i)(/[^\s'"]+\.(?:png|jpe?g|webp|gif))\b"#).unwrap());
    re.captures_iter(text).map(|c| c[1].to_string()).collect()
}

fn image_names(v: &Value) -> Vec<String> {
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
    use base64::Engine as _;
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
    Ok(crate::provider::Block::Image {
        media_type: media_type.to_string(),
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        source: path.display().to_string(),
        width,
        height,
    })
}

// ---------------------------------------------------------------------------
// The tool

/// The `Browser` tool call.
pub async fn browser_tool(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let hub = hub();
    {
        let ctl = hub.state().ext::<ControlState>();
        let mut dir = ctl.project_dir.lock().unwrap();
        if dir.is_none() {
            *dir = Some(ctx.cwd.clone());
            drop(dir);
            crate::browser::control::link_packages(hub.state());
        }
    }
    let reply = hub.call(&Client::for_session(&ctx.session_id), input).await;
    note_provenance(ctx, input, &reply);
    reply.into_outcome()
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
/// action and stream op by name. It goes out with every request, so it
/// stays small; `help` has the rest.
pub fn description(reg: &dyn ActionRegistry) -> String {
    let mut d = String::from(
        "Drive a real Chrome. navigate{url} shows the page as it now is, in text: [index] per control, grids as rows. That is all you \
         need to decide; its source is for debugging it. Act by index, or target: a description: click{target:\"Save\"}, \
         input{target,text}, fill{fields:{Email:\"a@b.c\",Country:\"Peru\",Terms:true},submit}. send_keys{keys:\"Enter\"} is the \
         keyboard: Tab, ArrowDown, Control+a, several apart by spaces. Each action, a key too, replies with how what changed now \
         looks: decide the next from that. A step takes a second; hundreds are fine. shot for pictures. help{about:NAME} \
         explains any name below.\n\nEndpoints: ",
    );
    let eps: Vec<&str> = ENDPOINTS.iter().map(|(name, _, _)| *name).collect();
    d.push_str(&eps.join(" "));
    let mut names: Vec<String> = OWN.iter().map(|(name, _, _)| name.to_string()).collect();
    names.extend(action_signatures(reg).into_iter().map(|(name, _)| name));
    d.push_str(&format!("\nActions: {}", names.join(" ")));
    d.push_str(&format!("\nstream ops: {}", STREAM_OPS.join(" ")));
    d
}

/// `help`: the guide; `about` one name or section; or everything.
pub fn help(reg: &dyn ActionRegistry, about: &str) -> String {
    let about = about.trim().trim_start_matches('/').to_lowercase();
    match about.as_str() {
        "" => GUIDE.trim_end().to_string(),
        "all" => help_text(reg),
        _ => help_about(reg, &about).unwrap_or_else(|| {
            format!("no action, endpoint, stream op or section is called {about:?}.\n\n{}", GUIDE.trim_end())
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
    if STREAM_OPS.contains(&about) {
        out.push_str(&format!("stream{{op:\"{about}\"}}: {}\n", stream_op_doc(about)));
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
    out.push_str("\n# Stream ops\n");
    for op in STREAM_OPS {
        out.push_str(&format!("- {op}: {}\n", stream_op_doc(op)));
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
        format!("({x}, {y})")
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

/// One short line for the transcript under a call.
pub fn result_summary(output: &str) -> String {
    let output = crate::security::provenance::body(output);
    let (status, rest) = match output.strip_prefix("HTTP ") {
        Some(r) => {
            let (code, rest) = r.split_once('\n').unwrap_or((r, ""));
            (Some(code.to_string()), rest)
        }
        None => (None, output),
    };
    let mut parts: Vec<String> = status.map(|c| vec![format!("HTTP {c}")]).unwrap_or_default();
    let first = rest.lines().next().unwrap_or("");
    match serde_json::from_str::<Value>(first) {
        Ok(Value::Object(v)) => {
            let pick = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
            if let Some(e) = pick("error").or_else(|| pick("message")) {
                parts.push(short(&e, 100));
            } else if let Some(e) = pick("extracted_content") {
                parts.push(short(&e, 100));
            } else if let Some(t) = pick("title") {
                parts.push(short(&t, 60));
                if let Some(u) = pick("url") {
                    parts.push(short(&u, 60));
                }
            } else if let Some(u) = pick("url") {
                parts.push(short(&u, 80));
            } else if let Some(p) = pick("path").or_else(|| pick("heatmap_path")) {
                parts.push(format!("saved {}", short(&p, 80)));
            } else if v.get("ok") == Some(&Value::Bool(true)) {
                parts.push("ok".into());
            }
        }
        _ => {
            if let Some(line) = rest.lines().find(|l| !l.trim().is_empty()) {
                parts.push(short(line, 100));
            }
        }
    }
    // What it did to the page: the first thing that changed.
    if let Some((_, after)) = output.split_once("--- changes ---\n") {
        let mut lines = after.lines().map(str::trim).filter(|l| !l.is_empty());
        if let Some(first) = lines.next() {
            parts.push(short(first, 60));
        }
        let more = lines.count();
        if more > 0 {
            parts.push(format!("+{more} more"));
        }
    }
    if output.contains(IMAGE_ATTACHED) {
        parts.push("image attached".into());
    }
    parts.join(" · ")
}

/// Calls that only look (no page interaction): never asked about.
pub fn is_read_only(input: &Value) -> bool {
    let Ok(call) = parse_call(input) else {
        return true;
    };
    match call.action.as_str() {
        "help" | "state" | "shot" | "decode" | "diff" | "align" | "frames" | "focus" | "tabs" | "apis" | "downloads"
        | "console" | "history" | "heartbeat" | "screenshot" | "viewport_size" | "element_bounds" | "find_text"
        | "find_elements" | "search_page" | "dropdown_options" | "wait" | "wait_for_visual_change" | "find" | "read" => true,
        "memory" => !["value", "append", "delete"].iter().any(|k| call.params.contains_key(*k)),
        "stream" => matches!(
            call.params.get("op").and_then(Value::as_str),
            Some("ping" | "frame" | "sample" | "region" | "motion" | "wait_change" | "wait_stable" | "probe_read")
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::control::SimpleRegistry;
    use std::collections::BTreeSet;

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
        for op in STREAM_OPS {
            assert!(word(&d, op) && word(&h, op), "{op}");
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
        for n in reg.names().iter().map(String::as_str).chain(ENDPOINTS.iter().map(|e| e.0)).chain(OWN.iter().map(|o| o.0)).chain(STREAM_OPS.iter().copied()) {
            let one = help(reg.as_ref(), n);
            assert!(one.starts_with(n) || one.starts_with("stream{op"), "{n}: {one}");
            assert!(one.len() < all.len() / 2, "{n} takes {} chars", one.len());
        }
        // Every section by name, and each line of the contract in one of them.
        let parts: Vec<String> = sections().into_iter().map(|(n, _)| help(reg.as_ref(), &n)).collect();
        assert_eq!(parts.len(), 7);
        for l in BROWSE_CONTRACT.lines().filter(|l| !l.trim().is_empty()) {
            assert!(parts.iter().any(|p| p.contains(l.trim())), "{l}");
        }
        assert!(help(reg.as_ref(), "frobnicate").contains("no action, endpoint, stream op or section"));
        assert!(description(reg.as_ref()).len() < 1500);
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
        assert_eq!(result_summary(&r.output), "HTTP 423 · locked");
        // The user reads what happened, not how the page is fenced off.
        let acted = "{\"ok\":true,\"extracted_content\":\"Sent keys: Tab\"}\n--- changes ---\nTotal 7\n[4] button \"Pay\"";
        let fenced = crate::security::provenance::envelope("browser:page", "call_1", acted);
        assert_eq!(result_summary(&fenced), "Sent keys: Tab · Total 7 · +1 more");
        assert_eq!(result_summary(acted), result_summary(&fenced));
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
        assert!(result_summary(&out.output).contains("image attached"));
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
        assert!(rows.iter().any(|r| r.contains("423")), "{rows:?}");
    }

    // Looking never asks; acting asks once, and "don't ask again" covers
    // the tool for the session.
    #[test]
    fn permissions_ask_only_to_act() {
        use crate::config::PermissionMode;
        use crate::permissions::{Decision, PermissionEngine};
        let engine = PermissionEngine::new(PathBuf::from("/w"), vec![], PermissionMode::Default, true, &Default::default(), &[], &[]);
        assert!(matches!(engine.check(TOOL_NAME, &json!({"action": "state"})), Decision::Allow));
        assert!(matches!(engine.check(TOOL_NAME, &json!({"action": "shot", "params": {"marks": 1}})), Decision::Allow));
        let click = json!({"action": "click", "params": {"index": 3}});
        assert!(matches!(engine.check(TOOL_NAME, &click), Decision::Ask(_)));
        engine.remember_session(TOOL_NAME, &click);
        assert!(matches!(engine.check(TOOL_NAME, &json!({"action": "type_paced", "params": {"text": "x"}})), Decision::Allow));
        assert_eq!(crate::permissions::permission_target(TOOL_NAME, &click), "click [3]");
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
        assert!(is_read_only(&json!({"action": "stream", "params": {"op": "frame"}})));
        assert!(!is_read_only(&json!({"action": "stream", "params": {"op": "act"}})));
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
            Mock::Text("The page is open.".into()),
        ])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 200_000, usize::MAX);
        let mut agent = crate::agent::create_main_agent(runtime, None, Vec::new(), Arc::new(crate::ui::DenyPrompter), None, None, Vec::new(), false).unwrap();
        agent.session_dir = dir.path().join(".meccha-test/session");
        let result = agent.run_turn("Open the fixture page.", &None).await;
        assert_eq!(result.subtype, "success");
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
