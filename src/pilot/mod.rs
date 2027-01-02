//! The agent's side of the browser: what makes one call enough.
//!
//! The daemon ([`crate::browser::control`]) keeps the engine's contract, one
//! endpoint or action at a time. The `Browser` tool drives it through this
//! layer, which
//!
//! - shows the page as short lines, one per control, named as the browser's
//!   accessibility tree names it ([`page`]);
//! - after an action waits until the page is at rest ([`watch`]) and answers
//!   with what changed, or the new page, or that nothing did, together with
//!   the dialogs, script errors, failed requests, downloads and tabs it set
//!   off;
//! - finds a target by description as well as by index, and keeps an index
//!   working when the page renders its element anew ([`aim`]);
//! - fills a form or runs several steps in one call, stopping at the first
//!   that fails ([`steps`]).
//!
//! Every action still goes through `POST /act` (locks, history, provenance).

pub mod aim;
mod board;
mod chooser;
pub(crate) mod film;
mod goes;
pub mod order;
pub mod hide;
pub mod page;
pub mod press;
pub mod steps;
pub mod watch;

use crate::browser::capture::{change, hold};
use crate::browser::control::Daemon;
use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::{Body, Request};
use crate::browser::dom::selector_map::DomState;
use crate::browser::dom::serialize::EMPTY_DOM_TEXT;
use crate::browser::net;
use crate::browser::pyfmt::truthy;
use crate::browser::session::{BrowserInstance, Page};
use crate::browser::traits::{EnhancedNode, IndexSource};
use crate::browser::actions::builtin::click::{Watched, LEFT};
use crate::browser::input::hands::{Hands, HELD};
use crate::browser::input::heard::{AtOnce, Meant, MOVED, MOVED_ON, UNANSWERED};
use crate::tools::browser::{Call, Reply};
use page::{Change, Line, View};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use watch::Watch;

/// Whether the page as a whole, not one field in it, listens to the
/// keyboard: a person finds that out by trying, the agent is told. And the
/// status its document was answered with.
const ABOUT_JS: &str = "[typeof getEventListeners === 'function' && [window, document, document.documentElement, document.body]\
    .some(t => t && ['keydown', 'keyup', 'keypress'].some(k => (getEventListeners(t)[k] || []).length > 0)),\
    (performance.getEntriesByType('navigation')[0] || {}).responseStatus || null]";

/// What the browser itself has against a form: it tells it in a bubble that is
/// no part of the page. (`:user-invalid`: only what was filled in or sent.)
const REFUSED_JS: &str = r#"(() => {
  const out = [];
  const visit = (r) => {
    for (const e of r.querySelectorAll(':user-invalid')) {
      if (!e.validationMessage) continue;
      const label = [...(e.labels || [])].map((l) => [...l.childNodes].filter((n) => !n.contains(e)).map((n) => n.textContent).join(' ')).join(' ');
      const name = (e.getAttribute('aria-label') || label || e.placeholder || e.name || e.id || e.type || '').trim().replace(/\s+/g, ' ').slice(0, 80);
      const line = `"${name}": ${e.validationMessage.slice(0, 200)}`;
      if (!out.includes(line)) out.push(line);
    }
    for (const e of r.querySelectorAll('*')) {
      if (e.shadowRoot) visit(e.shadowRoot);
      if (e.tagName === 'IFRAME') try { if (e.contentDocument) visit(e.contentDocument) } catch {}
    }
  };
  visit(document);
  return out;
})()"#;

/// The canvases and videos on screen that are large enough to work in.
const DRAWN_JS: &str = r#"[...document.querySelectorAll('canvas,video')].map((e) => [e.localName, e.getBoundingClientRect()])
  .filter(([, r]) => r.width * r.height >= 2500 && r.right > 0 && r.bottom > 0 && r.left < innerWidth && r.top < innerHeight)
  .sort(([, a], [, b]) => b.width * b.height - a.width * a.height).slice(0, 3)
  .map(([n, r]) => `a ${n}, ${Math.round(r.width)} wide and ${Math.round(r.height)} high, its left top at x ${Math.round(r.left)}, y ${Math.round(r.top)}`)"#;

/// Characters of a whole page (`state`) and of a page an action opened.
const STATE_BUDGET: usize = 22_000;
const PAGE_BUDGET: usize = 8_000;
const CHANGE_BUDGET: usize = 4_000;
/// How long an action that seems to do nothing is given to show an effect.
const PATIENCE: Duration = Duration::from_millis(450);
/// How long a page is waited for that says itself that it is at work.
const AT_WORK: Duration = Duration::from_secs(3);

/// Actions that act on the page: answered with what they changed.
const ACTS: &[&str] = &[
    "click", "input", "select_dropdown", "upload_file", "navigate", "go_back", "switch", "close", "search", "send_keys",
    "scroll", "find_text", "wait", "mouse_move", "mouse_click", "mouse_hold", "mouse_drag", "drag_native", "mouse_wheel",
    "touch_swipe", "touch_tap", "key_press", "key_hold", "type_paced", "resolve_dialog", "stop_loading",
];
/// Calls this layer answers itself.
pub const OWN: &[(&str, &str, &str)] = &[
    ("find", "query,limit?", "controls and text matching a description anywhere on the page, on screen or not, with [index]"),
    ("read", "query?,offset?,limit?,all?", "the page's text (rendered, main content, links); query picks the sections about it"),
    ("fill", "fields,submit?", "set many fields in one call: {\"Email\":\"a@b.c\",\"Country\":\"Canada\",\"I agree\":true}; any kind of control; submit: a button to click after, or true for Enter"),
    ("play", "steps,seconds? | code,see,keys,start?,region?,order?", "for what goes on by itself. With code it is an order: a few lines your hands follow at every new picture while you think, in the words Computer's play has; {\"action\":\"play\"} tells how one is written and how the running one does, stop:true ends it. With steps, how it moves: runs timed steps as batch does ([{\"action\":\"key_hold\",\"key\":\"ArrowRight\",\"seconds\":1.5},{\"action\":\"key_press\",\"key\":\"space\"}]; key_down/key_up for several at once), then watches for seconds more, and shows timed pictures of all of it, script errors and how often the page drew"),
];

#[derive(Clone, Default)]
struct Tab {
    /// The last view the agent was shown.
    shown: Option<Arc<View>>,
    /// The last capture.
    latest: Option<Arc<View>>,
    /// Every control of this document seen so far, by index.
    seen: Arc<BTreeMap<u64, Line>>,
    /// The texts each of them stood with: its row's, its card's.
    with: Arc<BTreeMap<u64, String>>,
    /// The file field the page wants filled.
    asks: Option<chooser::Asked>,
    /// The document whose pictures were looked at for what moves in it.
    glanced: String,
}

/// What the agent has seen, per tab.
#[derive(Default)]
pub struct Pilot {
    tabs: Mutex<HashMap<String, Tab>>,
    /// The pages this call looked at.
    looked: Mutex<Vec<Looked>>,
}

/// A page as it was looked at: its address, what it was answered with, and
/// what stood on it.
#[derive(Debug, Clone, PartialEq)]
pub struct Looked {
    pub url: String,
    pub status: Option<u16>,
    pub text: String,
}

/// The pages looked at since this was last asked.
pub fn looked(state: &DaemonState) -> Vec<Looked> {
    std::mem::take(&mut *state.ext::<Pilot>().looked.lock().unwrap())
}

/// Told when a page would have opened the system's file dialog.
const ASKS: &str = "the page asks for a file: upload_file{path} gives it one";
/// Of a step that failed and told nothing.
/// How it begins when a look came to nothing.
const UNREAD: &str = "the page could not be read";
const NO_REASON: &str = "it failed and gave no reason";

/// Whether the tool answers this call through this layer.
pub fn handles(call: &Call) -> bool {
    let a = call.action.as_str();
    ACTS.contains(&a)
        || OWN.iter().any(|(n, _, _)| *n == a)
        || (a == "state" && !call.params.get("lite").is_some_and(on) && !call.params.get("raw").is_some_and(on))
        || a == "batch"
        || (a == "act" && call.params.get("action").is_some_and(Value::is_string))
        || call.params.contains_key("target")
        || call.params.contains_key("shot")
}

/// A call this layer does not answer: what it holds down is remembered.
pub fn passes(state: &DaemonState, call: &Call) {
    film::plays(state, call);
}

fn on(v: &Value) -> bool {
    match v {
        Value::String(s) => !matches!(s.to_lowercase().as_str(), "" | "0" | "false" | "no" | "off"),
        v => truthy(v),
    }
}

/// How long something the page keeps taking away is looked for again.
const AGAIN: Duration = Duration::from_millis(2_500);

/// Whether nothing was done because the page moved, or only a part of a text
/// that is written over from its beginning; and the call names what it means,
/// so that it can be looked for again. A place says nothing of what was there.
fn unmoved(call: &Call, o: &Outcome) -> bool {
    let Some(e) = o.body.get("error").and_then(Value::as_str) else { return false };
    let named = |k: &str| call.params.get(k).is_some_and(|v| !v.is_null() && *v != 0);
    let over = || call.params.get("clear").is_none_or(on) && !call.params.get("text").and_then(Value::as_str).unwrap_or("").contains('\n');
    ["target", "index", "from", "index1"].iter().any(|k| named(k)) && (e.contains(LEFT) || e.contains(MOVED) || e.contains(MOVED_ON) && call.action == "input" && over())
}

/// One call's way through the browser.
pub struct Drive<'a> {
    daemon: &'a Daemon,
    who: &'a str,
    state: &'a Arc<DaemonState>,
    inst: Arc<BrowserInstance>,
    pilot: Arc<Pilot>,
    /// Elements found outside the index in this call: each capture replaces
    /// the index, so they are put back after it.
    found: Mutex<Vec<(u64, EnhancedNode)>>,
    /// What the agent's indices stood for when this step began: a look on the
    /// way may find another thing under the same one.
    judged: Mutex<BTreeMap<u64, aim::Seen>>,
    chooser: Mutex<Option<chooser::Chooser>>,
}

/// An action's outcome before it is put into words.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub ok: bool,
    pub status: u16,
    pub body: Map<String, Value>,
}

impl Outcome {
    pub fn done(text: impl Into<String>) -> Outcome {
        let mut body = Map::new();
        body.insert("ok".into(), json!(true));
        body.insert("extracted_content".into(), json!(text.into()));
        Outcome { ok: true, status: 200, body }
    }

    pub fn failed(why: impl Into<String>) -> Outcome {
        let mut body = Map::new();
        body.insert("ok".into(), json!(false));
        body.insert("error".into(), json!(why.into()));
        Outcome { ok: false, status: 200, body }
    }

    fn from(status: u16, body: Value) -> Outcome {
        let mut body = match body {
            Value::Object(m) => m,
            Value::Null => Map::new(),
            other => Map::from_iter([("result".to_string(), other)]),
        };
        // An action's own error arrives beside `ok: true`.
        let failed = status >= 400 || body.get("ok") == Some(&json!(false)) || body.get("error").is_some_and(truthy);
        if failed {
            body.insert("ok".into(), json!(false));
        }
        once_in(&mut body);
        if let Some(Value::String(s)) = body.get_mut("extracted_content") {
            let plain = s.trim_start_matches(|c: char| !c.is_ascii() || c.is_whitespace());
            if !plain.is_empty() {
                *s = plain.to_string();
            }
        }
        Outcome { ok: !failed, status, body }
    }

    /// What it says; one that failed always says that it did.
    pub fn text(&self) -> String {
        let get = |k: &str| self.body.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        get("error").or_else(|| get("extracted_content")).unwrap_or_else(|| if self.ok { "done".into() } else { NO_REASON.into() })
    }
}

/// Without what an action's answer says twice, or says for nothing.
fn once_in(body: &mut Map<String, Value>) {
    if body.contains_key("long_term_memory") && (body.contains_key("extracted_content") || body.contains_key("error")) {
        body.shift_remove("long_term_memory");
    }
    for k in ["disabled", "no_change_since_last_action"] {
        body.shift_remove(k);
    }
}

/// An answer that does not come from here, the same way; only an action's has
/// these, and a true `no_change_since_last_action` says something.
pub fn once(mut body: Value) -> Value {
    if let Some(b) = body.as_object_mut().filter(|b| b.contains_key("extracted_content") && b.get("no_change_since_last_action") != Some(&json!(true))) {
        once_in(b);
    }
    body
}

/// Answer `call`.
pub async fn run(daemon: &Daemon, who: &str, call: &Call) -> Reply {
    let Some(inst) = daemon.state.instance() else {
        return Reply::error("no browser session".into());
    };
    let d = Drive { daemon, who, state: &daemon.state, inst, pilot: daemon.state.ext::<Pilot>(), found: Mutex::default(), judged: Mutex::default(), chooser: Mutex::default() };
    let mut call = call.clone();
    // `act {action, params}` is the action itself.
    if let (true, Some(Value::String(name))) = (call.action == "act", call.params.get("action").cloned()) {
        let params = call.params.get("params").and_then(Value::as_object).cloned().unwrap_or_default();
        let timeout = call.timeout.clone().or_else(|| call.params.get("timeout").cloned());
        call = Call { action: name, params, timeout };
        if !handles(&call) {
            let o = d.send(&call).await;
            return d.reply(o, String::new());
        }
    }
    if call.action == "play" && order::is(&call.params) {
        return d.order(&call).await;
    }
    if !crate::tools::browser::looks_only(&call) && !matches!(call.action.as_str(), "js" | "evaluate") {
        order::other(d.state, &d.inst, who).await;
    }
    let mut reply = match call.action.as_str() {
        "state" => d.state_reply(&call).await,
        "find" => d.find_reply(&call).await,
        "read" => d.read_reply(&call).await,
        _ => d.act(call).await,
    };
    if let Some(over) = order::ended(d.state, who).await {
        reply.output.push_str(&format!("\n{}", over.trim_end()));
    }
    reply
}

impl Drive<'_> {
    async fn focused(&self) -> Result<Page, String> {
        self.inst.focused_page().await.map_err(|e| e.to_string())
    }

    fn tab(&self, target: &str) -> Tab {
        self.pilot.tabs.lock().unwrap().get(target).cloned().unwrap_or_default()
    }

    fn update(&self, target: &str, f: impl FnOnce(&mut Tab)) {
        let mut tabs = self.pilot.tabs.lock().unwrap();
        tabs.retain(|t, _| t == target || self.inst.registry().get(t).is_some());
        f(tabs.entry(target.to_string()).or_default());
    }

    fn dom(&self) -> Arc<DomState> {
        self.state.ext::<DomState>()
    }

    /// Run one call as it is.
    async fn send(&self, call: &Call) -> Outcome {
        let resp = self.daemon.call(call.request(self.who)).await;
        match resp.body {
            Body::Json(v) => {
                Outcome::from(resp.status, v)
            }
            Body::Text(t) | Body::Html(t) => {
                if resp.status >= 400 { Outcome { status: resp.status, ..Outcome::failed(t) } } else { Outcome::done(t) }
            }
            Body::Bytes { content_type, data } => Outcome::done(format!("[{} bytes of {content_type}]", data.len())),
        }
    }

    /// Capture the page and render it.
    async fn look(&self) -> Result<(Arc<View>, Map<String, Value>), String> {
        for last in [false, false, true] {
            // On the heap: it is large, and a part of nearly everything here.
            match Box::pin(self.look_once(last)).await {
                Ok(Some(seen)) => return Ok(seen),
                Err(e) if last || !e.starts_with(UNREAD) => return Err(e),
                _ => {}
            }
        }
        Err("the page could not be read".into())
    }

    /// One capture (`GET /state`): none when another page came up meanwhile,
    /// which would be the one's text under the other's address. The `last`
    /// one is taken as it is.
    async fn look_once(&self, last: bool) -> Result<Option<(Arc<View>, Map<String, Value>)>, String> {
        let page = self.focused().await?;
        // Not waited for: a page that is stopped does not answer.
        let was = tokio::spawn({
            let page = page.clone();
            async move { page.frame_tree().await }
        });
        self.dom().set_settled();
        // A capture that ran out of time (a large page, a loaded machine) is
        // taken again here rather than by the agent.
        let mut tries = 0;
        let (resp, body) = loop {
            // A page that keeps itself busy drawing stands still for it; asked
            // again, with a frame drawn before.
            let held = match tries {
                0 => Some(hold::hush(&page).await),
                _ => match hold::hold(&page).await {
                    hold::Drawing::Held(h) => Some(h),
                    _ => None,
                },
            };
            let resp = self.daemon.call(Request::get("/state").with_client(self.who)).await;
            if let Some(h) = held {
                h.release().await;
            }
            let Body::Json(Value::Object(body)) = resp.body else {
                return Err("the page could not be read".into());
            };
            tries += 1;
            if tries == 3 || !body.get("state_pending").is_some_and(truthy) || body.get("pending_dialog").is_some_and(truthy) {
                break (resp.status, body);
            }
        };
        if resp != 200 {
            return Err(body.get("error").and_then(Value::as_str).unwrap_or("the page could not be read").to_string());
        }
        if body.get("state_pending").is_some_and(truthy) && !body.get("pending_dialog").is_some_and(truthy) {
            return Err("the page is too busy to be read just now; what was done stands. `state` reads it again".into());
        }
        if body.get("pending_dialog").is_some_and(truthy) {
            return Err(body.get("note").and_then(Value::as_str).unwrap_or("the page could not be read").to_string());
        }
        if let Some(why) = body.get("unread").and_then(Value::as_str) {
            return Err(format!("{UNREAD} just now ({why}). `state` reads it again, shot shows it"));
        }
        let text = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let mut v = match self.dom().selector_map() {
            Some(m) if text("dom") != EMPTY_DOM_TEXT => View::of(&m, &self.dom().tail()),
            _ => View::default(),
        };
        (v.url, v.title) = (text("url"), text("title"));
        for (i, n) in self.found.lock().unwrap().iter() {
            if self.dom().engine_node(*i).is_err() {
                self.dom().adopt(*i, n.clone());
            }
        }
        let listens = json!({"expression": ABOUT_JS, "includeCommandLineAPI": true, "returnByValue": true});
        let pictures = v.pictures;
        let (tree, metrics, about, tabs, refused, drawn) = tokio::join!(
            page.frame_tree(),
            page.send("Page.getLayoutMetrics", Value::Null),
            page.send("Runtime.evaluate", listens),
            self.inst.refresh_targets(),
            page.evaluate(REFUSED_JS),
            async { if pictures { page.evaluate(DRAWN_JS).await.ok() } else { None } }
        );
        v.drawn = drawn.as_ref().and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        if let Ok(Value::Array(said)) = refused {
            let said = said.iter().filter_map(Value::as_str).map(|s| Line { text: format!("not accepted: {s}"), ..Line::default() });
            v.lines.splice(0..0, said);
        }
        let about = about.ok().and_then(|a| a.pointer("/result/value").cloned()).unwrap_or(Value::Null);
        v.takes_keys = about[0] == true;
        v.status = about[1].as_u64().and_then(|s| u16::try_from(s).ok());
        let tree = tree.unwrap_or(Value::Null);
        if let Ok(m) = metrics {
            let f = |p: &str| m.pointer(p).and_then(Value::as_f64).unwrap_or(0.0);
            let (top, height, all) = (f("/cssVisualViewport/pageY"), f("/cssVisualViewport/clientHeight"), f("/cssContentSize/height"));
            if height > 0.0 {
                v.pages_above = top / height;
                v.pages_below = ((all - height - top) / height).max(0.0);
            }
        }
        let of = |tree: &Value, what: &str| tree.pointer(what).and_then(Value::as_str).unwrap_or("").to_string();
        v.document = of(&tree, "/frame/loaderId");
        let was = if was.is_finished() { was.await.ok().and_then(Result::ok) } else { None };
        if !last && was.is_some_and(|was| of(&was, "/frame/loaderId") != v.document) {
            return Ok(None);
        }
        // The list of tabs can be behind the page.
        let unreachable = tree.pointer("/frame/unreachableUrl").is_some();
        if unreachable {
            v.status = Some(0);
        }
        if !unreachable && !of(&tree, "/frame/url").is_empty() {
            v.url = of(&tree, "/frame/url") + &of(&tree, "/frame/urlFragment");
        }
        // Chrome does not always say when a page got its title.
        if let Some(t) = tabs.unwrap_or_default().into_iter().find(|t| t.target_id == page.target_id() && t.url == v.url && t.url != "about:blank" && !t.title.is_empty()) {
            v.title = t.title;
        }
        // A password shown in clear is still one.
        let known = self.tab(page.target_id());
        if known.latest.as_ref().is_some_and(|l| l.document == v.document) {
            let secret = |l: &&mut Line| !l.secret && l.index.and_then(|i| known.seen.get(&i)).is_some_and(|k| k.secret);
            v.lines.iter_mut().chain(&mut v.covered).filter(secret).for_each(Line::conceal);
        }
        let v = Arc::new(v);
        self.saw(&v.url, v.status, v.words());
        self.update(page.target_id(), |t| {
            let same = t.latest.as_ref().is_some_and(|l| l.document == v.document);
            let mut seen = if same { (*t.seen).clone() } else { BTreeMap::new() };
            seen.extend(v.controls().filter_map(|l| l.index.map(|i| (i, l.clone()))));
            t.seen = Arc::new(seen);
            let mut with = if same { (*t.with).clone() } else { BTreeMap::new() };
            with.extend(v.company());
            t.with = Arc::new(with);
            if !same {
                t.asks = None;
            }
            t.latest = Some(v.clone());
        });
        // What is shown of the page is the page's, not ours.
        net::report_provenance(self.state, "GET /state", vec![v.url.clone()]);
        Ok(Some((v, body)))
    }

    /// What was read of a page counts as read, whoever asks for it later.
    fn saw(&self, url: &str, status: Option<u16>, text: String) {
        let page = Looked { url: url.to_string(), status, text };
        let mut looked = self.pilot.looked.lock().unwrap();
        if looked.last() != Some(&page) {
            looked.push(page);
        }
    }

    /// The last capture, or a first one.
    async fn view(&self) -> Result<Arc<View>, String> {
        let page = self.focused().await?;
        match self.tab(page.target_id()).latest {
            Some(v) => Ok(v),
            None => self.look().await.map(|(v, _)| v),
        }
    }

    async fn shown(&self, v: &Arc<View>) {
        if let Some(t) = self.inst.focused_target() {
            self.update(&t, |tab| tab.shown = Some(v.clone()));
            // The tab as the person left it has been looked at.
            self.inst.met(&t, true).await;
        }
    }

    fn reply(&self, o: Outcome, below: String) -> Reply {
        let v = Value::Object(o.body);
        let status = if o.status >= 400 { format!("HTTP {}\n", o.status) } else { String::new() };
        let mut output = format!("{status}{}", crate::tools::browser::render_json(&v));
        if !below.is_empty() {
            output.push('\n');
            output.push_str(&below);
        }
        Reply { output, is_error: !o.ok, image_path: crate::tools::browser::image_path_in(&v), ..Reply::default() }
    }

    /// `state`: the page, whole.
    async fn state_reply(&self, call: &Call) -> Reply {
        let line = call.params.get("from").and_then(aim::as_index).unwrap_or(1) as usize;
        if let Some(why) = crate::browser::input::dialogs::blocked_by(self.state, &self.inst) {
            return self.reply(Outcome::failed(why), String::new());
        }
        let mut held = None;
        let from = Instant::now();
        if let Ok(page) = self.focused().await {
            held = hold::calm(self.state, &page).await;
            // A page still loading is waited for as after an action.
            Watch::open(self.state, &self.inst, &page).brief().settle(self.state).await;
        }
        let restless = from.elapsed() > watch::RESTLESS;
        let looked = self.look().await;
        if let Some(h) = held {
            h.ease().await;
        }
        let (v, body) = match looked {
            Ok(x) => x,
            // A dialog in the way, or a page too busy to answer.
            Err(e) => return self.reply(Outcome::failed(e), String::new()),
        };
        self.shown(&v).await;
        let mut head = Map::new();
        head.insert("url".into(), json!(v.url));
        head.insert("title".into(), json!(v.title));
        // Only what says something.
        for k in ["tab_lost", "browser_dead", "soft_block_suspected", "memory_keys", "observer_note", "note"] {
            if let Some(x) = body.get(k).filter(|x| truthy(x)) {
                head.insert(k.into(), x.clone());
            }
        }
        let frames: Vec<Value> = body
            .get("cross_origin_frames")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|f| json!({"frame_id": f["frame_id"], "url": f["url"]}))
            .collect();
        if !frames.is_empty() {
            head.insert("frames".into(), json!(frames));
        }
        let mut below = format!("--- page ---\n{}", v.show_from(line, STATE_BUDGET));
        if v.lines.is_empty() {
            below.push_str(if v.pictures { "(no text or controls: the page is drawn, see shot)" } else { "(the page is empty)" });
        } else if v.pictures {
            below.push_str(&format!("\n{}", v.drawings()));
        }
        below.push_str(&aim::unseen(&v.unread, false));
        if let Some(goes) = self.goes(&v, restless).await {
            below.push_str(&format!("\n{goes}"));
        }
        self.reply(Outcome { ok: true, status: 200, body: head }, below)
    }

    /// An action, with the file dialogs it opens handed over.
    async fn act(&self, call: Call) -> Reply {
        let acts = ACTS.contains(&call.action.as_str()) || matches!(call.action.as_str(), "fill" | "batch");
        if let (true, Ok(page)) = (acts, self.focused().await) {
            let held = chooser::Chooser::hold(&self.inst, &page).await;
            *self.chooser.lock().unwrap() = Some(held);
        }
        let reply = Box::pin(self.acted(call)).await;
        let held = self.chooser.lock().unwrap().take();
        if let Some(held) = held {
            held.release().await;
        }
        reply
    }

    /// Whether the page has just asked for a file.
    fn asks_for_a_file(&self) -> bool {
        let asked = self.chooser.lock().unwrap().as_mut().and_then(|c| c.asked());
        let (Some(asked), Some(target)) = (asked, self.inst.focused_target()) else { return false };
        self.update(&target, |t| t.asks = Some(asked));
        true
    }

    /// An action, and what it did.
    async fn acted(&self, mut call: Call) -> Reply {
        let look = call.params.shift_remove("look").as_ref().is_none_or(on);
        let shot = picture_wanted(&mut call).filter(on);
        let page = match self.focused().await {
            Ok(p) => p,
            Err(e) => return self.reply(Outcome::failed(e), String::new()),
        };
        let before = self.tab(page.target_id()).shown;
        let fast = call.action == "batch" && call.params.get("fast").is_some_and(on);
        let mut watch = Watch::open(self.state, &self.inst, &page);
        watch.presses = matches!(call.action.as_str(), "click" | "mouse_click" | "touch_tap" | "key_press" | "send_keys");
        self.state.ext::<Watched>().0.store(true, Ordering::Relaxed);
        let mut notes = Vec::new();
        let _brisk = matches!(call.action.as_str(), "fill" | "batch").then(|| self.inst.cursor().map(|c| c.brisk()));
        let plays = film::plays(self.state, &call);
        let mut outcome = match call.action.as_str() {
            "fill" => self.fill(&call, &mut watch, &mut notes).await,
            "batch" if call.params.get("film").is_some_and(on) => Box::pin(self.filmed(&call, &mut watch, &mut notes)).await,
            // A key held down moves something: what it did is the answer,
            // whichever way it was asked for.
            "key_hold" => {
                let mut play = call.clone();
                play.action = "batch".into();
                play.params = [("steps".to_string(), json!([{"action": "key_hold", "params": call.params}]))].into_iter().collect();
                Box::pin(self.filmed(&play, &mut watch, &mut notes)).await
            }
            "batch" | "wait" if plays && !fast => Box::pin(self.held(&call, &mut watch, &mut notes)).await,
            "batch" => Box::pin(self.batch(&call, &mut watch, &mut notes)).await,
            _ => Box::pin(self.step(call.clone(), &mut notes)).await,
        };
        self.state.ext::<Watched>().0.store(false, Ordering::Relaxed);
        let acts = ACTS.contains(&call.action.as_str()) || matches!(call.action.as_str(), "fill" | "batch");
        if !look || !acts || fast {
            if self.asks_for_a_file() {
                notes.push(ASKS.into());
            }
            return Box::pin(self.pictured(shot, self.reply(outcome, notes.join("\n")))).await;
        }
        let below = self.after(&page, before, &mut watch, &outcome, notes).await;
        outcome.body.shift_remove("found");
        Box::pin(self.pictured(shot, self.reply(outcome, below))).await
    }

    /// `reply` with a picture of the page as it is now, where one is wanted:
    /// the whole view, or the part `shot` names as `clip` does.
    async fn pictured(&self, shot: Option<Value>, mut reply: Reply) -> Reply {
        let Some(part) = shot.filter(|_| reply.image_path.is_none()) else { return reply };
        let mut params = Map::new();
        if part.is_array() || part.as_str().is_some_and(|p| p.contains(',')) {
            params.insert("clip".into(), part);
        }
        let o = self.send(&Call { action: "shot".into(), params, timeout: None }).await;
        let said = |k: &str| o.body.get(k).and_then(Value::as_str);
        match said("path").filter(|_| o.ok) {
            Some(path) => {
                let scale = said("coordinates").map_or(String::new(), |c| format!(" ({c})"));
                reply.output.push_str(&format!("\npicture after it: {path}{scale}"));
                reply.image_path = Some(path.into());
            }
            None => reply.output.push_str(&format!("\n(no picture: {})", o.text())),
        }
        reply
    }

    /// Resolve the target, then run the action (or this layer's better
    /// version of it).
    /// One step. What the page takes away before it is pressed is looked for
    /// again as the agent meant it: nothing has been done by then.
    async fn step(&self, call: Call, notes: &mut Vec<String>) -> Outcome {
        let (from, told) = (Instant::now(), notes.len());
        if !crate::tools::browser::looks_only(&call) {
            crate::tools::so_far::acts();
        }
        self.judged.lock().unwrap().clear();
        let mut again = false;
        loop {
            self.at_once(again);
            let o = self.step_once(call.clone(), notes).await;
            self.at_once(false);
            if again && from.elapsed() > AGAIN || !unmoved(&call, &o) {
                return o;
            }
            again = true;
            notes.truncate(told);
        }
    }

    /// Whether a text goes in at once: after the page has interrupted it.
    fn at_once(&self, yes: bool) {
        self.state.ext::<AtOnce>().0.store(yes, Ordering::Relaxed);
    }

    async fn step_once(&self, mut call: Call, notes: &mut Vec<String>) -> Outcome {
        if let Err(e) = self.aim(&mut call, notes).await {
            return Outcome::failed(e);
        }
        if call.action == "input" {
            if let Err(e) = self.at_the_focus(&mut call).await {
                return Outcome::failed(e);
            }
        }
        match call.action.as_str() {
            "wait" => self.wait_or_held(&call).await,
            "find_text" => self.find_text(&call).await,
            "scroll" => self.scroll(&call).await,
            "select_dropdown" => self.select(&call, notes).await,
            "input" if self.disabled(&call) => Outcome::failed("that field is disabled; nothing typed"),
            "click" => {
                let mut o = self.send(&call).await;
                // What was hit by the name the page view gives it, not by its markup.
                let line = call.params.get("index").and_then(aim::as_index).and_then(|i| self.line(i)).filter(|l| !l.name.is_empty());
                let row = Some(self.state.ext::<Meant>().row()).filter(|r| !r.is_empty()).map_or(String::new(), |r| format!(" ({r})"));
                if let (Some(l), Some(Value::String(said))) = (line, o.body.get_mut("extracted_content")) {
                    if let Some(desc) = said.strip_prefix("Clicked ") {
                        let after = [". Automatically switched", UNANSWERED].iter().find_map(|w| desc.find(w)).map_or("", |i| &desc[i..]);
                        *said = format!("Clicked {} \"{}\"{row}{after}", l.role, page::cap(&l.name, 80));
                    }
                }
                o
            }
            "upload_file" => {
                let o = self.send(&call).await;
                if let (true, Some(t)) = (o.ok, self.inst.focused_target()) {
                    self.update(&t, |t| t.asks = None);
                }
                o
            }
            _ => self.send(&call).await,
        }
    }

    /// Wait for the page to come to rest and say what is different.
    async fn after(&self, page: &Page, before: Option<Arc<View>>, watch: &mut Watch, outcome: &Outcome, notes: Vec<String>) -> String {
        if watch.blocked(self.state) {
            let mut out = watch.facts(self.state).await;
            out.extend(notes);
            return out.join("\n");
        }
        let held = hold::calm(self.state, page).await;
        // Aside: together these steps are more than a thread's stack holds.
        let out = Box::pin(self.settled(page, before, watch, outcome, notes, held.is_some())).await;
        if let Some(h) = held {
            h.ease().await;
        }
        out
    }

    async fn settled(&self, page: &Page, before: Option<Arc<View>>, watch: &mut Watch, outcome: &Outcome, notes: Vec<String>, held: bool) -> String {
        let mut went_along = None;
        let from = Instant::now();
        // Where the work goes on in another tab, this one is not waited for.
        if self.inst.focused_target().is_none_or(|t| t == page.target_id()) {
            watch.settle(self.state).await;
            went_along = self.go_along(watch).await;
        }
        let restless = from.elapsed() > watch::RESTLESS;
        let mut same_tab = true;
        if let Ok(now) = self.focused().await {
            if now.target_id() != page.target_id() {
                same_tab = false;
                Watch::open(self.state, &self.inst, &now).arrive(self.state).await;
            }
        }
        if watch.blocked(self.state) {
            let mut out = watch.facts(self.state).await;
            out.extend(notes);
            return out.join("\n");
        }
        let mut looked = self.look().await;
        let quiet = |l: &Result<(Arc<View>, Map<String, Value>), String>, before: &Option<Arc<View>>| match (l, before) {
            (Ok((v, _)), Some(b)) => b.document == v.document && Change::between(b, v).is_empty(),
            _ => false,
        };
        // Nothing yet: an effect can take a moment to start.
        if outcome.ok && same_tab && quiet(&looked, &before) && watch.linger(self.state, PATIENCE).await {
            looked = self.look().await;
        }
        // One held still for the look comes to nothing meanwhile.
        let worked = if outcome.ok && same_tab && !held { Box::pin(self.works_on(page, before.as_deref(), watch, &mut looked)).await } else { None };
        // What happened first: the notes can hold a whole page.
        let mut out = watch.facts(self.state).await;
        out.extend(worked);
        if self.asks_for_a_file() {
            out.push(ASKS.into());
        }
        if let Some(tab) = went_along {
            out.push(format!("it opened a new tab, {tab}, where you are now"));
        }
        for (id, url) in watch.new_tabs() {
            let tab = crate::browser::session::tab_id(&id);
            if self.inst.focused_target().as_deref() != Some(id.as_str()) {
                out.push(format!("new tab {tab}: {} (switch{{tab_id}} to go there)", page::cap(&url, 120)));
            }
        }
        let (v, body) = match looked {
            Ok(x) => x,
            Err(e) => {
                if watch.dialogs.is_empty() {
                    out.push(format!("({e})"));
                }
                out.extend(notes);
                return out.join("\n");
            }
        };
        if let Some(n) = body.get("observer_note").and_then(|n| n.get("text")).and_then(Value::as_str) {
            out.push(format!("observer note: {n}"));
        }
        out.extend(notes);
        let before = if same_tab { before } else { self.inst.focused_target().and_then(|t| self.tab(&t).shown) };
        self.shown(&v).await;
        let around = outcome.body.get("found").and_then(Value::as_str).filter(|_| before.as_ref().is_some_and(|b| b.document == v.document));
        out.push(match around.and_then(|t| near(&v, t)) {
            Some(lines) => lines,
            None => describe(before.as_deref(), &v, outcome.ok),
        });
        if before.is_none_or(|b| b.document != v.document) {
            out.extend(self.goes(&v, restless).await);
        }
        out.retain(|l| !l.is_empty());
        out.join("\n")
    }

    /// Where the page says itself that it is at work on what was done, the
    /// answer is what it comes to. What it said meanwhile, or that it still
    /// says so.
    async fn works_on(&self, page: &Page, before: Option<&View>, watch: &mut Watch, looked: &mut Result<(Arc<View>, Map<String, Value>), String>) -> Option<String> {
        let (hands, from) = (self.state.ext::<Hands>(), Instant::now());
        let mut said: Option<String> = None;
        loop {
            let Some(now) = looked.as_ref().ok().and_then(|(v, _)| at_work(before, v)) else {
                return said.map(|first| format!("(first, for {:.1} s: {first}, then what follows)", from.elapsed().as_secs_f64()));
            };
            let left = AT_WORK.saturating_sub(from.elapsed());
            if hands.held() || watch.blocked(self.state) || page.is_closed() {
                return None;
            }
            if left.is_zero() {
                return Some(format!("({now} is still there after {} s; wait with \"gone\" ends when a text goes)", AT_WORK.as_secs()));
            }
            said.get_or_insert(now);
            tokio::select! {
                biased;
                () = hands.until_held() => return None,
                // In short turns: a change can come just before this listens.
                _ = watch::change_within(page, left.min(PATIENCE)) => {}
            }
            watch.settle(self.state).await;
            *looked = self.look().await;
        }
    }

    /// A press that opened one tab leads there, whether it was aimed by name
    /// or by place, as it would for a person. The tab's id then.
    async fn go_along(&self, watch: &Watch) -> Option<String> {
        if !watch.presses || watch.blocked(self.state) {
            return None;
        }
        self.inst.opened().await;
        let new = watch.new_tabs();
        let [(id, _)] = new.as_slice() else { return None };
        let tab = crate::browser::session::tab_id(id);
        self.send(&Call { action: "switch".into(), params: json!({"tab_id": tab}).as_object().cloned().unwrap_or_default(), timeout: None }).await.ok.then_some(tab)
    }

    /// [`Self::wait`], which ends when the person writes, and when an agent
    /// this one works with does or is done: only time passes here.
    async fn wait_or_held(&self, call: &Call) -> Outcome {
        let (hands, from) = (self.state.ext::<Hands>(), Instant::now());
        tokio::select! {
            biased;
            o = self.wait(call) => o,
            () = hands.until_held() => Outcome::done(format!("{HELD} The wait ended after {:.1} s.", from.elapsed().as_secs_f64())),
            () = hands.until_called() => Outcome::done(format!("The wait ended after {:.1} s: an agent you work with wrote to you or is done, and that follows. Call wait again if it still matters.", from.elapsed().as_secs_f64())),
        }
    }

    /// `wait`: for something to appear or go, for the page or a part of it to
    /// be at rest, or just for a while.
    async fn wait(&self, call: &Call) -> Outcome {
        let seconds = call.params.get("seconds").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        let text = |k: &str| call.params.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        // All agents share the browser, one call at a time: a longer wait is
        // several, and the answer says so.
        let more = if seconds.is_some_and(|s| s > 30.0) { ", the longest at once so that other agents get their turn; call wait again to go on" } else { "" };
        if let Some(still) = call.params.get("still").filter(|v| on(v)) {
            let rest = still.as_f64().or_else(|| still.as_str()?.parse().ok()).filter(|s| *s > 0.0).unwrap_or(0.5);
            return self.at_rest(call, rest.min(30.0), seconds.unwrap_or(10.0).clamp(0.1, 30.0), more).await;
        }
        let (want, gone) = match (text("for"), text("gone")) {
            (Some(t), _) => (t, false),
            (None, Some(t)) => (t, true),
            _ => {
                let s = seconds.unwrap_or(3.0).clamp(0.0, 30.0);
                tokio::time::sleep(Duration::from_secs_f64(s)).await;
                return Outcome::done(format!("Waited {s} s{more}"));
            }
        };
        let limit = seconds.unwrap_or(10.0).clamp(0.0, 30.0);
        let t0 = std::time::Instant::now();
        loop {
            let (there, unseen) = self.on_page(&want).await;
            let s = t0.elapsed().as_secs_f64();
            // Not where nobody could look: that is no sign of its going.
            if there == Some(!gone) {
                return Outcome::done(format!("\"{want}\" {} after {s:.1} s{}", if gone { "went" } else { "appeared" }, if gone { unseen.as_str() } else { "" }));
            }
            if s >= limit {
                return Outcome::failed(format!("\"{want}\" {} within {limit} s{more}{unseen}", if gone { "did not go" } else { "did not appear" }));
            }
            let Ok(page) = self.focused().await else {
                return Outcome::failed("the tab is gone");
            };
            let slice = Duration::from_secs_f64((limit - s).clamp(0.02, 0.5));
            if watch::change_within(&page, slice).await.is_none() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    /// `wait {still}`: until nothing moves, in the page, an element or a
    /// region (x,y its middle, w,h).
    async fn at_rest(&self, call: &Call, rest: f64, limit: f64, more: &str) -> Outcome {
        let page = match self.focused().await {
            Ok(p) => p,
            Err(e) => return Outcome::failed(e),
        };
        let num = |k: &str| call.params.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        let mut region = None;
        if let Some(i) = call.params.get("index").and_then(aim::as_index) {
            let Some(boxes) = crate::browser::capture::links(self.state).resolver() else {
                return Outcome::failed("the element cannot be found on the page");
            };
            match boxes.resolve_index(&page, i as i64).await {
                Ok(b) => region = Some(b),
                Err(e) => return Outcome::failed(e.message),
            }
        } else if let (Some(x), Some(y)) = (num("x"), num("y")) {
            let (w, h) = (num("w").unwrap_or(1.0).max(1.0), num("h").unwrap_or(1.0).max(1.0));
            region = Some([x - w / 2.0, y - h / 2.0, w, h]);
        }
        let what = if region.is_some() { "The region" } else { "The page" };
        match change::still(&page, region, Duration::from_secs_f64(rest), Duration::from_secs_f64(limit)).await {
            Ok(change::Rest::Still { after, rest }) => {
                Outcome::done(format!("{what} was at rest for {:.1} s, from {:.1} s after the start", rest.as_secs_f64(), after.as_secs_f64()))
            }
            // A machine too busy to look often enough: not known, and said so.
            Ok(change::Rest::Moves(_, ago, looks)) if ago.as_secs_f64() >= rest.min(limit) => {
                Outcome::failed(format!("{what} may be at rest: nothing changed in the last {:.1} s, but only {looks} picture{} could be taken in that time, too few to be sure{more}", ago.as_secs_f64(), if looks == 1 { "" } else { "s" }))
            }
            Ok(change::Rest::Moves(last, ago, _)) => {
                let last = last.map(|c| {
                    let [x, y, w, h] = c.area.map(|v| v.round() as i64);
                    format!("; the last change was {:.1} s before the end, {}% of it, at left {x}, top {y}, {w} wide, {h} high", ago.as_secs_f64(), c.percent)
                });
                Outcome::failed(format!("{what} was not at rest for {rest} s within {limit} s{}{more}", last.unwrap_or_default()))
            }
            Err(e) => Outcome::failed(e.message),
        }
    }

    /// `read`: the rendered page's text.
    async fn read_reply(&self, call: &Call) -> Reply {
        let page = match self.focused().await {
            Ok(p) => p,
            Err(e) => return Reply::error(e),
        };
        let html = match page.evaluate(READ_JS).await {
            Ok(v) => v.as_str().unwrap_or_default().to_string(),
            Err(e) => return Reply::error(format!("could not read the page: {e}")),
        };
        let url = page.info().map(|t| t.url).unwrap_or_default();
        let base = reqwest::Url::parse(&url).ok();
        let all = call.params.get("all").is_some_and(on);
        let mut e = crate::research::html::extract(&html, base.as_ref(), all);
        // What counts as the main content can be a guess that misses.
        if !all && e.text.chars().count() * 5 < e.full_len {
            e = crate::research::html::extract(&html, base.as_ref(), true);
        }
        let num = |k: &str| call.params.get(k).and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())).map(|n| n as usize);
        let query = call.params.get("query").and_then(Value::as_str).unwrap_or("");
        self.saw(&url, None, format!("{}\n{}", e.title.as_deref().unwrap_or_default(), e.text));
        let text = crate::tools::web::present_page(&e.text, query, num("offset"), num("limit"));
        net::report_provenance(self.state, "GET /state", vec![url.clone()]);
        let head = json!({"url": url, "title": e.title.unwrap_or_default()});
        Reply { output: format!("{head}\n--- text ---\n{text}"), ..Reply::default() }
    }
}

/// The document's HTML with open shadow roots and same-origin frames in
/// place, and what is typed into its fields.
const READ_JS: &str = r#"(() => {
  const skip = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'SVG', 'svg', 'LINK', 'META']);
  const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
  const attrs = (e) => ['href', 'src', 'alt', 'title', 'role', 'id', 'class', 'colspan', 'aria-hidden']
    .filter((a) => e.hasAttribute(a)).map((a) => ` ${a}="${esc(e.getAttribute(a)).replace(/"/g, '&quot;')}"`).join('');
  const out = [];
  const walk = (n) => {
    if (n.nodeType === 3) { out.push(esc(n.data)); return; }
    if (n.nodeType !== 1) { if (n.nodeType === 11 || n.nodeType === 9) n.childNodes.forEach(walk); return; }
    if (skip.has(n.tagName)) return;
    const t = n.tagName.toLowerCase();
    if (n.checkVisibility && t !== 'html' && t !== 'body' && !n.checkVisibility() && getComputedStyle(n).display !== 'contents') return;
    out.push(`<${t}${attrs(n)}>`);
    if (t === 'iframe') { try { if (n.contentDocument && n.contentDocument.body) n.contentDocument.body.childNodes.forEach(walk); } catch (_) {} }
    else if (n.shadowRoot) n.shadowRoot.childNodes.forEach(walk);
    else if (t === 'slot' && n.assignedNodes().length) n.assignedNodes().forEach(walk);
    else if (t === 'textarea' || t === 'input') out.push(esc(n.type === 'password' || /(current|new)-password/i.test(n.getAttribute('autocomplete') || '') ? '' : n.value || ''));
    else n.childNodes.forEach(walk);
    out.push(`</${t}>`);
  };
  out.push('<html><head><title>' + esc(document.title) + '</title></head>');
  if (document.body) walk(document.body);
  return out.join('') + '</html>';
})()"#;

/// The lines around a text that was scrolled to.
fn near(v: &View, text: &str) -> Option<String> {
    let low = |s: &str| page::squash(s).to_lowercase();
    let want: String = low(text).chars().take(80).collect();
    let at = v.lines.iter().position(|l| low(&l.text).contains(&want))?;
    let part = View { lines: v.lines[..(at + 9).min(v.lines.len())].to_vec(), covered: Vec::new(), ..v.clone() };
    Some(format!("--- around it ---\n{}", part.show_from(at.saturating_sub(4) + 1, CHANGE_BUDGET)))
}

/// The picture an action is to come back with; of a batch, what any of its
/// steps asks for, as it is at the end.
fn picture_wanted(call: &mut Call) -> Option<Value> {
    let mut wanted = call.params.shift_remove("shot");
    for step in call.params.get_mut("steps").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        let inner = step.get_mut("params").and_then(Value::as_object_mut).and_then(|p| p.shift_remove("shot"));
        wanted = step.shift_remove("shot").or(inner).or(wanted);
    }
    wanted
}

/// What came with an action and says, in any language, that the page is still
/// at work on it: a short text that ends in dots, a locked button that does,
/// or a part marked as busy.
fn at_work(before: Option<&View>, now: &View) -> Option<String> {
    // Many new lines are content, and content may be cut short with dots.
    const FEW: usize = 4;
    const SHORT: usize = 60;
    // Where hands play in time, it goes on without waiting.
    if now.takes_keys && now.pictures {
        return None;
    }
    let new = match before.filter(|b| b.document == now.document) {
        Some(b) => Change::between(b, now).lines,
        None => now.lines.clone(),
    };
    let dots = |s: &str| (s.ends_with("...") || s.ends_with('…')) && s.chars().any(char::is_alphanumeric) && s.chars().count() <= SHORT;
    let few = new.len() <= FEW;
    let works = |l: &&Line| {
        // What a control is, behind its name and value.
        let state = l.text.rsplit('"').next().unwrap_or("");
        match l.index {
            Some(_) => state.contains(" busy") || state.contains(" disabled") && dots(l.name.trim_end()),
            None => few && l.role.is_empty() && dots(l.text.trim_end()),
        }
    };
    new.iter().find(works).map(|l| page::squash(&l.text))
}

/// What the agent is told about the page after an action.
fn describe(before: Option<&View>, now: &View, ok: bool) -> String {
    let whole = |why: &str| {
        let pictures = if now.pictures { format!("\n{}", now.drawings()) } else { String::new() };
        format!("--- {why}: {} {} ---\n{}{pictures}", page::cap(&now.title, 80), page::cap(&now.url, 160), now.show(PAGE_BUDGET))
    };
    let Some(b) = before else { return whole("page") };
    if b.document != now.document {
        return whole("page");
    }
    let c = Change::between(b, now);
    let mut out = String::new();
    if b.url != now.url {
        out.push_str(&format!("now at {}\n", page::cap(&now.url, 160)));
    }
    if c.lines.len() > 12 && c.lines.len() > 2 * c.kept {
        // Next to nothing stayed: a new page in all but the document.
        return out + &whole("page");
    }
    let same = c.is_empty() && out.is_empty();
    if !c.is_empty() {
        out.push_str(&format!("--- changes ---\n{}", c.show(CHANGE_BUDGET)));
    }
    let focus = |v: &View| v.lines.iter().find(|l| l.focused).cloned();
    let new_focus = focus(now).filter(|f| focus(b).is_none_or(|g| g.index != f.index));
    if let Some(f) = new_focus.filter(|f| !c.lines.iter().any(|l| l.index == f.index)) {
        out.push_str(&format!("\nfocus is on [{}] {}", f.index.unwrap_or(0), page::cap(&f.text, 120)));
    }
    if (b.pages_above - now.pages_above).abs() > 0.02 {
        out.push_str(&format!("\n({:.1} pages above, {:.1} below)", now.pages_above, now.pages_below));
    }
    if !now.covered.is_empty() && now.covered != b.covered {
        out.push_str(&format!("\n({} controls are now behind what is on top)", now.covered.len()));
    }
    if same && ok && (b.pages_above - now.pages_above).abs() <= 0.02 {
        let drawn = if now.pictures { format!(" {}", now.drawings()) } else { String::new() };
        out = format!("no visible change in the page's text or controls{drawn}\n{}", out.trim());
    }
    out.trim().to_string()
}

#[cfg(test)]
mod hard;
#[cfg(test)]
mod held;
#[cfg(test)]
mod moving;
#[cfg(test)]
mod sight;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod two;
