//! What a press does, told from what lies under it at that moment: the page
//! is asked, not an earlier picture of it. Every press of every action goes
//! to Chrome as one of a few commands, so one gate there ([`Gate`]) sees all
//! of them, those of actions added later too, and may stop one before
//! anything has happened.

use super::super::cdp::CdpClient;
use super::super::session::BrowserInstance;
use super::drag::Grip;
use super::reach::on_top;
use super::targeting::send;
use serde::Deserialize;
use serde_json::{json, Value};
use futures_util::future::BoxFuture;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// `press.js` with what it takes from `who.js`.
fn press_js() -> &'static str {
    static ALL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ALL.get_or_init(|| include_str!("press.js").replacen("WHO", super::heard::WHO_JS.trim(), 1))
}

const WORLD: &str = "meccha-press";
/// Longest wait for a page to say what lies there.
const ASK: Duration = Duration::from_millis(2_500);
/// How long a field that was seen to have the keyboard is taken to keep it.
const WRITING: Duration = Duration::from_millis(300);

/// In what way something is pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum How {
    /// By the mouse or a finger, at a place.
    Point,
    /// What is held is let go at another place.
    Drop,
    Enter,
    /// With Ctrl or Cmd: many pages send with it.
    SendKeys,
    Space,
    /// By a script of the caller's.
    Script,
    /// OK to what the page asks.
    Answer,
}

/// What the page says of the place, or of what has the keyboard. Roles and
/// names; nothing of a secret field's value.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Under {
    /// Nothing there takes a press.
    pub nothing: bool,
    pub title: String,
    /// The words of the small window it is in.
    pub says: String,
    pub role: String,
    /// The control itself, then those it stands in that are pressed too.
    pub names: Vec<(String, String)>,
    /// It is a field: its name.
    pub field: Option<String>,
    /// A field of several lines, where Enter may only begin another.
    pub long: bool,
    /// A list of the browser's own: an entry is only chosen.
    pub native: bool,
    /// A press may do something there, and the page does not say what: a
    /// drawing, a picture without words, a frame that does not answer.
    pub unknown: bool,
    /// The texts it stands with: its row's, its group's.
    pub beside: Vec<String>,
    /// Those that tell it from others like it, and whether there are any.
    pub row: String,
    pub among: bool,
    /// What a thing dropped there falls into.
    pub zones: Vec<String>,
    /// The controls before it, the nearest first; of a field that Enter is
    /// pressed in, that field first.
    pub near: Vec<(String, String)>,
    /// The controls after it that can be pressed; first the one its form is
    /// sent with.
    pub after: Vec<(String, String)>,
    /// What is written on the page, by the fields' names.
    pub fields: Vec<(String, String)>,
    /// What stands in a field as pieces of its own, as chosen recipients do,
    /// each `"Name" <address>`; and for one whose text holds them too, what is
    /// typed beside them. Also the text of fields that are not shown.
    pub pieces: Vec<(String, String, Option<String>)>,
}

/// One press on its way to the page.
#[derive(Clone, Debug)]
pub struct Press {
    pub how: How,
    /// `None`: the page did not say in time.
    pub under: Option<Under>,
    /// The script, of [`How::Script`].
    pub code: String,
}

/// Looks at every press right before it happens.
pub trait Gate: Send + Sync {
    /// Whether anything is asked on the page that is open now. If not, a
    /// press costs nothing here.
    fn looks(&self) -> bool;
    /// `Err`: it does not happen, and why.
    fn press(&self, press: &Press) -> Result<(), String>;
}

/// Where the button went down, and what the place was called.
#[derive(Clone, Debug)]
pub(crate) struct Lies {
    x: f64,
    y: f64,
    names: Vec<String>,
}

impl Lies {
    pub fn name(&self) -> Option<&str> {
        self.names.iter().map(|n| n.trim()).find(|n| !n.is_empty())
    }
}

/// The gate of one browser, and what is held down.
#[derive(Default)]
pub struct Gates {
    inst: Mutex<Weak<BrowserInstance>>,
    gate: Mutex<Option<Arc<dyn Gate>>>,
    down: Mutex<Option<Lies>>,
    /// When a field was seen to have the keyboard, while nothing has moved
    /// it since: spaces in a text need no look each.
    writing: Mutex<Option<std::time::Instant>>,
    /// What goes down now is taken along, not pressed.
    along: AtomicBool,
    /// How long the looks took, in milliseconds.
    took: Mutex<Vec<f64>>,
}

/// Until this is dropped, what goes down is taken along.
pub(crate) struct Along(Arc<Gates>);

impl Drop for Along {
    fn drop(&mut self) {
        self.0.along.store(false, Ordering::Relaxed);
    }
}

impl Gates {
    pub(crate) fn of(inst: &Arc<BrowserInstance>) -> Arc<Gates> {
        let gates = inst.cdp().gates();
        *gates.inst.lock().unwrap() = Arc::downgrade(inst);
        gates
    }

    fn open(&self) -> Option<(Arc<dyn Gate>, Arc<BrowserInstance>)> {
        let gate = self.gate.lock().unwrap().clone()?;
        let inst = self.inst.lock().unwrap().upgrade()?;
        gate.looks().then_some((gate, inst))
    }

    /// How long each look of this session took, in milliseconds.
    pub fn took(&self) -> Vec<f64> {
        self.took.lock().unwrap().clone()
    }

    /// A command on its way: when it presses something, that is looked at
    /// first.
    pub(crate) fn before<'a>(&'a self, cdp: &'a CdpClient, method: &'a str, params: &'a Value, sid: Option<&'a str>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(self.look(cdp, method, params, sid))
    }

    /// A thing is dragged or a finger swipes from one place to `far` enough
    /// another one: only where it ends counts.
    pub(crate) fn takes_along(self: &Arc<Self>, far: f64) -> Along {
        self.along.store(far > 10.0, Ordering::Relaxed);
        Along(self.clone())
    }

    /// What is held down is out of the hands for now, and where it was taken.
    pub(crate) fn lay_down(&self) -> Option<Lies> {
        self.down.lock().unwrap().take()
    }

    pub(crate) fn take_up(&self, lies: Option<Lies>) {
        *self.down.lock().unwrap() = lies;
    }

    async fn look(&self, cdp: &CdpClient, method: &str, params: &Value, sid: Option<&str>) -> Result<(), String> {
        let Some(sid) = sid.filter(|_| method.starts_with("Input.dispatch")) else { return Ok(()) };
        let kind = params["type"].as_str().unwrap_or("");
        let at = |v: &Value| Some((v["x"].as_f64()?, v["y"].as_f64()?));
        let (how, place) = match method {
            "Input.dispatchMouseEvent" => match kind {
                // The right one only opens a menu.
                "mousePressed" if params["button"] != "right" => (How::Point, at(params)),
                "mouseReleased" => {
                    let down = self.down.lock().unwrap().clone();
                    let far = |(x, y): (f64, f64)| down.as_ref().is_some_and(|d| (d.x - x).hypot(d.y - y) > 4.0);
                    match at(params).filter(|p| far(*p)) {
                        Some(p) => (How::Drop, Some(p)),
                        None => {
                            *self.down.lock().unwrap() = None;
                            return Ok(());
                        }
                    }
                }
                _ => return Ok(()),
            },
            "Input.dispatchDragEvent" if kind == "drop" => (How::Drop, at(params)),
            "Input.dispatchTouchEvent" if kind == "touchStart" => (How::Point, params.pointer("/touchPoints/0").and_then(at)),
            "Input.dispatchKeyEvent" if matches!(kind, "keyDown" | "rawKeyDown") && params["autoRepeat"] != true => match keyed(params) {
                Some(How::Space) if self.writing.lock().unwrap().is_some_and(|at| at.elapsed() < WRITING) => return Ok(()),
                Some(how) => (how, None),
                None => {
                    // Any key of several letters may take the keyboard along.
                    if params["key"].as_str().is_none_or(|k| k.chars().count() > 1) {
                        *self.writing.lock().unwrap() = None;
                    }
                    return Ok(());
                }
            },
            _ => return Ok(()),
        };
        *self.writing.lock().unwrap() = None;
        let gone = || {
            if how == How::Drop {
                *self.down.lock().unwrap() = None;
            }
        };
        let Some((gate, inst)) = self.open() else {
            gone();
            return Ok(());
        };
        let from = std::time::Instant::now();
        let mut under = match place {
            Some((x, y)) => at_point(cdp, &inst, sid, how, x, y).await,
            None => focused(cdp, &inst, sid).await,
        };
        self.took.lock().unwrap().push(from.elapsed().as_secs_f64() * 1000.0);
        if how == How::Space && under.as_ref().is_some_and(|u| u.field.is_some()) {
            *self.writing.lock().unwrap() = Some(std::time::Instant::now());
        }
        if how == How::Drop {
            // What is dragged lies under the pointer too.
            let held = self.down.lock().unwrap().clone().map(|d| d.names).unwrap_or_default();
            if let Some(u) = &mut under {
                u.zones.retain(|z| !held.contains(z));
                u.names.retain(|(_, n)| !held.contains(n));
            }
        }
        let press = Press { how, under, code: String::new() };
        let along = how == How::Point && self.along.load(Ordering::Relaxed);
        let said = if along { Ok(()) } else { gate.press(&press).map_err(|why| refused(how, &why)) };
        match (&said, how, place) {
            (Ok(()), How::Point, Some((x, y))) if method == "Input.dispatchMouseEvent" => {
                let names = press.under.map(|u| u.names.into_iter().map(|(_, n)| n).chain(u.field).collect()).unwrap_or_default();
                *self.down.lock().unwrap() = Some(Lies { x, y, names });
            }
            (Err(_), How::Drop, _) => self.put_back(cdp, method, params, sid, &inst).await,
            _ => {}
        }
        gone();
        said
    }

    /// What was held goes back to where it was taken: no button stays down.
    async fn put_back(&self, cdp: &CdpClient, method: &str, params: &Value, sid: &str, inst: &BrowserInstance) {
        let Some(down) = self.lay_down() else { return };
        let n = |k: &str| params[k].as_f64().unwrap_or(0.0);
        let button = ["right", "middle"].into_iter().find(|b| params["button"] == **b).unwrap_or("left");
        let grip = Grip {
            hand: super::together::Hand { who: cdp.together().whose_turn(), order: false },
            cdp: cdp.clone(),
            sid: sid.to_string(),
            frame: inst.registry().by_session(sid).map(|t| t.target_id).unwrap_or_default(),
            button,
            mods: params["modifiers"].as_i64().unwrap_or(0),
            from: (down.x, down.y),
            at: (n("x"), n("y")),
            data: (method == "Input.dispatchDragEvent").then(|| params["data"].clone()),
        };
        grip.back().await;
    }
}

/// Whether a key may press what has the keyboard.
fn keyed(params: &Value) -> Option<How> {
    let with = params["modifiers"].as_i64().unwrap_or(0);
    match (params["key"].as_str().unwrap_or(""), params["code"].as_str().unwrap_or("")) {
        ("Enter" | "\n" | "\r", _) | (_, "Enter" | "NumpadEnter") => Some(if with & (2 | 4) != 0 { How::SendKeys } else { How::Enter }),
        (" ", _) | (_, "Space") => Some(How::Space),
        _ => None,
    }
}

/// How a refusal begins, by what was not done.
const NOT_DONE: &[(&str, &[How])] = &[
    ("nothing was pressed: ", &[How::Point]),
    ("it was not dropped there, but put back: ", &[How::Drop]),
    ("that key was not pressed: ", &[How::Enter, How::SendKeys, How::Space]),
    ("the script was not run: ", &[How::Script]),
    ("it was not answered: ", &[How::Answer]),
];

fn refused(how: How, why: &str) -> String {
    format!("{}{why}", NOT_DONE.iter().find(|(_, all)| all.contains(&how)).map_or("", |(words, _)| words))
}

/// Whether an error says that the gate stopped a press.
pub fn is_refused(error: &str) -> bool {
    NOT_DONE.iter().any(|(words, _)| error.contains(words))
}

/// From here on every press is shown to `gate` first; `None` ends that.
pub fn watch(inst: &Arc<BrowserInstance>, gate: Option<Arc<dyn Gate>>) {
    *Gates::of(inst).gate.lock().unwrap() = gate;
}

/// How long the looks before a press took so far, in milliseconds.
pub fn took(inst: &Arc<BrowserInstance>) -> Vec<f64> {
    Gates::of(inst).took()
}

/// The same look for a script of the caller's, right before it runs.
pub(crate) async fn script(inst: &Arc<BrowserInstance>, sid: &str, code: &str) -> Result<(), String> {
    if !presses_by_script(code) {
        return Ok(());
    }
    let Some((gate, inst)) = Gates::of(inst).open() else { return Ok(()) };
    let under = if clicks_by_script(code) { in_script(&inst, sid, code).await } else { None };
    gate.press(&Press { how: How::Script, under, code: code.to_string() }).map_err(|why| refused(How::Script, &why))
}

/// The same look for a press the engine itself makes by script.
pub(crate) async fn by_script(cdp: &CdpClient, sid: &str, node: i64) -> Result<(), String> {
    let Some((gate, inst)) = cdp.gates().open() else { return Ok(()) };
    let under = of_node(cdp, &inst, sid, None, node).await;
    gate.press(&Press { how: How::Point, under, code: String::new() }).map_err(|why| refused(How::Point, &why))
}

/// The same for one the page knows only by its words, an entry of a list.
pub(crate) fn named(cdp: &CdpClient, name: &str) -> Result<(), String> {
    let Some((gate, _)) = cdp.gates().open() else { return Ok(()) };
    let under = Under { role: "option".into(), names: vec![("option".into(), name.into())], ..Under::default() };
    gate.press(&Press { how: How::Point, under: Some(under), code: String::new() }).map_err(|why| refused(How::Point, &why))
}

/// Whether a question of the page's may be answered OK without anybody
/// reading it, where the caller has said so in advance.
pub(crate) fn may_answer(cdp: &CdpClient, question: &str) -> bool {
    let under = Under { says: question.into(), ..Under::default() };
    cdp.gates().open().is_none_or(|(gate, _)| gate.press(&Press { how: How::Answer, under: Some(under), code: String::new() }).is_ok())
}

async fn world(cdp: &CdpClient, sid: &str, frame: &str) -> Option<i64> {
    let ask = json!({"frameId": frame, "worldName": WORLD, "grantUniveralAccess": true});
    send(cdp, "Page.createIsolatedWorld", ask, Some(sid)).await.ok()?["executionContextId"].as_i64()
}

fn read(r: &Value) -> Option<Under> {
    // An element that cannot be asked is one nothing is known of.
    if r.get("exceptionDetails").is_some() {
        return Some(Under { unknown: true, ..Under::default() });
    }
    serde_json::from_value(r.pointer("/result/value")?.clone()).ok()
}

async fn of_backend(cdp: &CdpClient, sid: &str, frame: &str, node: i64, how: &str, at: (f64, f64)) -> Option<Under> {
    let world = world(cdp, sid, frame).await?;
    let r = send(cdp, "DOM.resolveNode", json!({"backendNodeId": node, "executionContextId": world}), Some(sid)).await.ok()?;
    let object = r.pointer("/object/objectId")?.as_str()?.to_string();
    let ask = json!({"objectId": object, "functionDeclaration": press_js(), "arguments": [{"value": how}, {"value": at.0}, {"value": at.1}], "returnByValue": true});
    let said = send(cdp, "Runtime.callFunctionOn", ask, Some(sid)).await.ok();
    let _ = send(cdp, "Runtime.releaseObject", json!({"objectId": object}), Some(sid)).await;
    read(&said?)
}

async fn within(asked: impl std::future::Future<Output = Option<Under>>) -> Option<Under> {
    tokio::time::timeout(ASK, asked).await.ok().flatten()
}

/// What lies at a point of the page or frame whose session `sid` is, in the
/// pixels its input is sent in.
pub async fn at_point(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str, how: How, x: f64, y: f64) -> Option<Under> {
    within(async {
        let place = on_top(inst, cdp, sid, x, y).await?;
        let Some(node) = place.node else { return Some(Under { nothing: true, ..Under::default() }) };
        let kind = if how == How::Drop { "drop" } else { "point" };
        of_backend(cdp, &place.session, &place.frame_id, node, kind, place.at.unwrap_or((x, y))).await
    })
    .await
}

/// What a press on this node does.
/// `frame`: the one it is in, where that is known.
pub async fn of_node(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str, frame: Option<&str>, node: i64) -> Option<Under> {
    within(async {
        let mut frames: Vec<String> = frame.map(str::to_string).into_iter().chain(inst.registry().by_session(sid).map(|t| t.target_id)).collect();
        let mut tried = 0;
        loop {
            for f in &frames[tried..] {
                if let Some(under) = of_backend(cdp, sid, f, node, "point", (0.0, 0.0)).await {
                    return Some(under);
                }
            }
            if tried > 0 {
                return None;
            }
            // In another frame of the same process.
            tried = frames.len();
            let tree = send(cdp, "Page.getFrameTree", Value::Null, Some(sid)).await.ok()?;
            let mut open = vec![tree.get("frameTree")?.clone()];
            while let Some(f) = open.pop() {
                if let Some(id) = f.pointer("/frame/id").and_then(Value::as_str).filter(|id| !frames.iter().any(|f| f == id)) {
                    frames.push(id.to_string());
                }
                open.extend(f.get("childFrames").and_then(Value::as_array).into_iter().flatten().cloned());
            }
        }
    })
    .await
}

/// What a press on the one element `selector` names in a frame does.
pub async fn of_selector(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str, frame: &Value, selector: &Value) -> Option<Under> {
    within(async {
        let (sid, world) = super::frames::frame_world(cdp, inst, sid, frame, WORLD).await.ok()?;
        let code = format!("({}).call(document.querySelector({selector}), 'point', 0, 0)", press_js());
        read(&send(cdp, "Runtime.evaluate", json!({"expression": code, "contextId": world, "returnByValue": true}), Some(&sid)).await.ok()?)
    })
    .await
}

/// What has the keyboard, in the page `sid` is the session of or a frame in
/// it.
pub async fn focused(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str) -> Option<Under> {
    let ask = move |sid: String, also: &'static str| async move {
        let frame = inst.registry().by_session(&sid)?.target_id;
        let world = world(cdp, &sid, &frame).await?;
        let code = format!("(() => {{ const e = {}; {also} return ({}).call(e, 'keys', 0, 0); }})()", super::secret::FOCUSED_JS, press_js());
        let ask = json!({"expression": code, "contextId": world, "returnByValue": true});
        send(cdp, "Runtime.evaluate", ask, Some(&sid)).await.ok()
    };
    within(async {
        let r = ask(sid.to_string(), "if (e && /^i?frame$/i.test(e.localName)) return 'frame';").await?;
        if r.pointer("/result/value") != Some(&json!("frame")) {
            return read(&r);
        }
        // A frame of another site has a session of its own.
        for t in inst.registry().snapshot().into_iter().filter(|t| t.kind == "iframe") {
            let Some(s) = t.session_id.filter(|s| s != sid) else { continue };
            let Some(r) = ask(s, "if (!document.hasFocus() || !e || /^i?frame$/i.test(e.localName)) return 'frame';").await else { continue };
            if r.pointer("/result/value") != Some(&json!("frame")) {
                return read(&r);
            }
        }
        None
    })
    .await
}

fn found(cell: &'static std::sync::OnceLock<regex::Regex>, pattern: &str, code: &str) -> bool {
    cell.get_or_init(|| regex::Regex::new(pattern).expect("valid regex")).is_match(code)
}

/// Whether a script may press or send something by itself, as it is written.
pub fn presses_by_script(code: &str) -> bool {
    clicks_by_script(code) || sends_by_script(code) || !calls_by_script(code).is_empty()
}

/// `x.click()`, `f.submit()`, an event made for it.
pub fn clicks_by_script(code: &str) -> bool {
    static CLICKS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static EVENTS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    found(&CLICKS, r#"(?:\.\s*|\[\s*['"`])(?:click|submit|requestSubmit)(?:['"`]\s*\])?\s*(?:\(|\?\.|\.\s*(?:call|apply|bind)\b)"#, code)
        || code.contains("dispatchEvent") && found(&EVENTS, r#"['"`](?:(?:dbl)?click|submit|(?:mouse|pointer|key|touch)\w+)['"`]"#, code)
}

/// A form it sends off, without its button.
pub fn submits_by_script(code: &str) -> bool {
    static SUBMITS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    found(&SUBMITS, r#"(?:\.\s*|\[\s*['"`])(?:submit|requestSubmit)(?:['"`]\s*\])?\s*(?:\(|\?\.|\.\s*(?:call|apply|bind)\b)"#, code)
        || code.contains("dispatchEvent") && ["'submit'", "\"submit\"", "`submit`"].iter().any(|w| code.contains(w))
}

/// A request that changes something where it goes, wherever in the script its
/// method is written.
pub fn sends_by_script(code: &str) -> bool {
    static ALONE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static ASKS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static METHOD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static SOCKET: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    found(&ALONE, r"(?i)\bsendBeacon\b|(?:\$|\bjquery|\baxios)\s*\.\s*(?:post|put|patch|delete)\s*\(", code)
        || found(&ASKS, r"(?i)\bfetch\b|\bXMLHttpRequest\b|\baxios\b|\bajax\b|\bnew\s+Request\b", code) && found(&METHOD, r#"(?i)['"`](?:post|put|patch|delete)['"`]"#, code)
        || code.contains("WebSocket") && found(&SOCKET, r"\.\s*send\s*\(", code)
}

/// The page's own functions it calls, by the words in their names:
/// `sendMessage()` is "send message".
pub fn calls_by_script(code: &str) -> Vec<String> {
    static CALLS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static WORDS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let calls = CALLS.get_or_init(|| regex::Regex::new(r"([\w$.]+)\s*\(").expect("valid regex"));
    let words = WORDS.get_or_init(|| regex::Regex::new(r"[A-Z]?[a-z]+|[A-Z]+").expect("valid regex"));
    let own = |name: &str| ["function ", "const ", "let ", "var "].iter().any(|w| code.contains(&format!("{w}{name}")));
    let mut out: Vec<String> = Vec::new();
    let page = |path: &str| ["window.", "globalThis.", "self.", "top.", "parent."].iter().find_map(|w| path.strip_prefix(w)).unwrap_or(path).to_string();
    // What hangs on something else is not the page's own.
    for name in calls.captures_iter(code).map(|c| page(&c[1])).filter(|n| !n.contains('.') && !own(n)) {
        let said: Vec<String> = words.find_iter(&name).map(|w| w.as_str().to_lowercase()).collect();
        let said = said.join(" ");
        if said.contains(' ') && !out.contains(&said) {
            out.push(said);
        }
    }
    out
}

/// The addresses a script that sends something names, as http ones.
pub fn sent_to(code: &str) -> Vec<String> {
    if !sends_by_script(code) {
        return Vec::new();
    }
    let schemes = [("http://", "http://"), ("https://", "https://"), ("ws://", "http://"), ("wss://", "https://")];
    words_in(code).iter().filter_map(|w| schemes.iter().find_map(|(from, to)| Some(format!("{to}{}", w.strip_prefix(from)?)))).collect()
}

/// The words in quotes in a script: what it looks for on the page.
pub fn words_in(code: &str) -> Vec<String> {
    static QUOTED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let quoted = QUOTED.get_or_init(|| regex::Regex::new(r#""((?:[^"\\\n]|\\.)*)"|'((?:[^'\\\n]|\\.)*)'|`((?:[^`\\]|\\.)*)`"#).expect("valid regex"));
    let mut out: Vec<String> = Vec::new();
    for c in quoted.captures_iter(code) {
        let Some(w) = (1..4).find_map(|i| c.get(i)) else { continue };
        let w = w.as_str().replace("\\\"", "\"").replace("\\'", "'");
        if !w.trim().is_empty() && w.len() <= 200 && !out.contains(&w) && out.len() < 60 {
            out.push(w);
        }
    }
    out
}

/// The controls a script names, in the page or frame whose session `sid` is.
pub async fn in_script(inst: &Arc<BrowserInstance>, sid: &str, code: &str) -> Option<Under> {
    let cdp = inst.cdp();
    let mut words = words_in(code);
    if code.contains("form") || code.contains("ubmit") {
        words.push("()form".into());
    }
    within(async {
        let frame = inst.registry().by_session(sid)?.target_id;
        let world = world(cdp, sid, &frame).await?;
        let code = format!("({}).call(null, 'script', 0, 0, {})", press_js(), json!(words));
        read(&send(cdp, "Runtime.evaluate", json!({"expression": code, "contextId": world, "returnByValue": true}), Some(sid)).await.ok()?)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_that_presses_is_told_from_one_that_reads() {
        for code in ["document.querySelector('#buy').click()", "f.submit()", "document.forms[0].requestSubmit()", "b['click']()", "b?.click?.()", "HTMLElement.prototype.click.call(b)", "b.dispatchEvent(new MouseEvent('click'))"] {
            assert!(clicks_by_script(code), "{code}");
        }
        for code in ["document.querySelector('button[type=submit]').innerText", "x.addEventListener('click', f)", "return document.title", "x.clicks", "el.onclick === null", "x.removeEventListener('a', f)", "function sendRow(r) { return r } sendRow(1)", "const m = new Map(); m.delete('a')", "f.dispatchEvent(new Event('input'))"] {
            assert!(!clicks_by_script(code) && !sends_by_script(code) && calls_by_script(code).is_empty(), "{code}");
        }
        for code in ["fetch('/a', {method: 'POST'})", "navigator.sendBeacon('/a', b)", "$.post('/a')", "const x = new XMLHttpRequest(); x.open(\"put\", u)", "const how = 'POST'; await fetch(u, {method: how, body})", "fetch(new Request(u, {method: `DELETE`}))", "new WebSocket(u).send('hi')"] {
            assert!(sends_by_script(code), "{code}");
        }
        assert!(!sends_by_script("await (await fetch('/a')).json()"));
        assert!(submits_by_script("document.forms[0].submit()") && submits_by_script("HTMLFormElement.prototype.submit.call(f)") && !submits_by_script("q('button[type=submit]').click()"));
        assert_eq!(calls_by_script("await window.sendMessage('hi'); parse(buyNow ()); a.placeOrder(); b[0].sendAll()"), ["send message", "buy now"]);
        assert_eq!(sent_to("navigator.sendBeacon('https://x.example/a', 'b')"), ["https://x.example/a"]);
        assert_eq!(words_in(r#"q('#buy', "Buy \"now\"")"#), ["#buy", "Buy \"now\""]);
    }

    #[test]
    fn only_keys_that_press_are_looked_at() {
        let key = |key: &str, with: i64| keyed(&json!({"key": key, "modifiers": with}));
        assert_eq!((key("Enter", 0), key("Enter", 2), key("Enter", 4), key(" ", 0), key("a", 2)), (Some(How::Enter), Some(How::SendKeys), Some(How::SendKeys), Some(How::Space), None));
    }
}
