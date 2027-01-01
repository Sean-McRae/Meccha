//! Whether the page took a press, and whether it was the one meant. Chrome
//! presses a place, not a thing: a row pushed in above puts another button
//! there. So what is meant is marked when the action begins, with what it
//! stands with (`who.js`), and a listener that is there before the page's own
//! compares it at the event itself (`heard.js`): where another thing lies
//! there, the page gets no press and no letter. And a click that fell between
//! two drawings of the same button Chrome answers like any other, and nothing
//! happened: what the page did not take is not called done.

use super::super::cdp::CdpClient;
use super::super::daemon_state::DaemonState;
use super::super::session::BrowserInstance;
use super::super::traits::{ActionCtx, EnhancedNode};
use super::mouse::TargetArgs;
use super::reach::on_top;
use super::targeting::{send, session_for_node};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

pub(super) const WHO_JS: &str = include_str!("who.js");
const HEARD_JS: &str = include_str!("heard.js");
/// The isolated world of every document the listener lives in.
pub(crate) const WORLD: &str = "meccha-ear";
/// A page that is busy gets this long to say what it got.
const PATIENCE: Duration = Duration::from_secs(3);

/// Said behind a press of which the page has said nothing yet.
pub const UNANSWERED: &str = ". The page is busy and has not answered since: whether it took that is not known yet";

/// How every message begins that a press was not taken.
pub const NOT_TAKEN: &str = "the page did not take it: ";

/// How every message begins of a press or a text that was meant for another
/// thing than lies there now. The page got none of it.
pub const MOVED: &str = "the page moved, nothing was ";

/// The same where a part of the text had been written by then.
pub const MOVED_ON: &str = "the page moved while this was typed: ";

/// How it begins where the page gives the keyboard to something else.
pub const NOT_TYPED: &str = "nothing was typed: ";

/// Whether an error says that the page moved.
pub fn has_moved(error: &str) -> bool {
    error.contains(MOVED) || error.contains(MOVED_ON)
}

/// What a thing on the page is, for other scripts of Meccha's.
pub fn who_js() -> &'static str {
    WHO_JS.trim()
}

fn setup() -> &'static str {
    static ALL: OnceLock<String> = OnceLock::new();
    ALL.get_or_init(|| HEARD_JS.replacen("WHO", WHO_JS.trim(), 1).trim().to_string())
}

/// What a tab is set up with: the listener in every document, before the
/// page's own.
pub(crate) fn at_start() -> Value {
    json!({"source": format!("({})(window, document.readyState === 'loading' && !document.body)", setup()), "worldName": WORLD, "runImmediately": true})
}

/// What the call was judged by, for the action that carries it out: each
/// thing as it was then, by the number of its node. And back, what the one
/// that was pressed stands with.
#[derive(Default)]
pub struct Meant(Mutex<HashMap<i64, Value>>, Mutex<String>);

impl Meant {
    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    pub fn put(&self, node: i64, was: Value) {
        self.0.lock().unwrap().insert(node, was);
    }

    pub fn take(&self, node: i64) -> Option<Value> {
        self.0.lock().unwrap().remove(&node)
    }

    pub fn pressed(&self, row: &str) {
        *self.1.lock().unwrap() = row.to_string();
    }

    pub fn row(&self) -> String {
        std::mem::take(&mut *self.1.lock().unwrap())
    }
}

/// Set where a page has interrupted a text before: the next one is put in at
/// once instead of letter by letter, so that there is less to interrupt.
#[derive(Default)]
pub struct AtOnce(pub std::sync::atomic::AtomicBool);

/// What came of putting a whole text into a field.
pub enum Put {
    /// It holds this now.
    Has(String),
    /// It is for several boxes, a letter each.
    ByLetters,
    Not,
}

/// A thing of the page, compared with what a view of it showed.
pub enum Fits {
    /// It is that, and this is what it is. The node it is now, where the
    /// page has thrown the other away.
    Yes(Value, Option<i64>),
    /// The page does not say it in those words.
    No(Value),
    Gone,
    /// The page did not answer, or cannot be asked.
    Unsaid,
}

/// Whether a node still is what a view showed: `{name, lines}`, its words and
/// the last ones it stood with, or `{is}`, what it was when it was found.
/// `follow`: where the page has drawn it anew,
/// the one that is the same counts, and the action finds it by what it is.
pub async fn fits(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str, node: &EnhancedNode, want: &Value, follow: bool) -> Fits {
    let asked = async {
        let known = on_node(cdp, inst, sid, node.backend_node_id, "fits(this, a, b)", &[want.clone(), json!(follow)], true).await;
        if known.is_some() || !follow || want.is_null() {
            return (known, None);
        }
        // Thrown away by the page, nothing can be asked about it any more.
        let attrs: serde_json::Map<String, Value> = node.attributes.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        let what = format!("lost({}, {}, {want})", json!(node.tag.to_lowercase()), Value::Object(attrs));
        let said = in_world(cdp, inst, sid, None, &what, true).await;
        if said.as_ref().and_then(|v| v.pointer("/result/value/0")) != Some(&json!(true)) {
            return (said, None);
        }
        let now = match in_world(cdp, inst, sid, None, "held()", false).await {
            Some(r) => node_of(cdp, sid, &r).await,
            None => None,
        };
        (said.filter(|_| now.is_some()), now)
    };
    let Ok((said, anew)) = tokio::time::timeout(PATIENCE, asked).await else { return Fits::Unsaid };
    match said.map(|v| v.pointer("/result/value").cloned().unwrap_or(Value::Null)) {
        Some(v) if v[1].is_object() => if v[0] == true { Fits::Yes(v[1].clone(), anew) } else { Fits::No(v[1].clone()) },
        Some(v) if v[0] == false => Fits::Gone,
        _ => Fits::Unsaid,
    }
}

async fn world(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str, frame: Option<&str>) -> Option<i64> {
    let frame = match frame {
        Some(f) => f.to_string(),
        None => inst.registry().by_session(sid)?.target_id,
    };
    send(cdp, "Page.createIsolatedWorld", json!({"frameId": frame, "worldName": WORLD}), Some(sid)).await.ok()?.get("executionContextId")?.as_i64()
}

/// Calls one of the listener's own functions in a page or frame.
async fn in_world(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str, frame: Option<&str>, what: &str, by_value: bool) -> Option<Value> {
    let world = world(cdp, inst, sid, frame).await?;
    let ask = json!({"expression": format!("({})(window, false).{what}", setup()), "contextId": world, "returnByValue": by_value});
    send(cdp, "Runtime.evaluate", ask, Some(sid)).await.ok().filter(|v| v.get("exceptionDetails").is_none())
}

/// The node of an element that a script has given back.
async fn node_of(cdp: &CdpClient, sid: &str, r: &Value) -> Option<i64> {
    let object = r.pointer("/result/objectId")?.as_str()?;
    let node = send(cdp, "DOM.describeNode", json!({"objectId": object}), Some(sid)).await.ok();
    let _ = cdp.begin("Runtime.releaseObject", json!({"objectId": object}), Some(sid));
    node?.pointer("/node/backendNodeId")?.as_i64()
}

/// Calls one of the listener's own functions with a node, in the document the
/// node is in. `a`, `b`, `c` are the arguments.
async fn on_node(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str, node: i64, what: &str, args: &[Value], by_value: bool) -> Option<Value> {
    let world = world(cdp, inst, sid, None).await?;
    let r = send(cdp, "DOM.resolveNode", json!({"backendNodeId": node, "executionContextId": world}), Some(sid)).await.ok()?;
    let object = r.pointer("/object/objectId")?.as_str()?.to_string();
    let code = format!("function (a, b, c) {{ return ({})(this.ownerDocument.defaultView || window, false).{what}; }}", setup());
    let args: Vec<Value> = args.iter().map(|v| json!({"value": v})).collect();
    let ask = json!({"objectId": object, "functionDeclaration": code, "arguments": args, "returnByValue": by_value});
    let said = send(cdp, "Runtime.callFunctionOn", ask, Some(sid)).await.ok();
    let _ = cdp.begin("Runtime.releaseObject", json!({"objectId": object}), Some(sid));
    said.filter(|v| v.get("exceptionDetails").is_none())
}

/// Before the mouse goes there: a press outside what is shown of the page
/// arrives, but at nothing. A page too busy to say its size is not asked
/// twice.
pub async fn on_page(cdp: &CdpClient, sid: &str, x: f64, y: f64) -> Result<(), String> {
    let asked = tokio::time::timeout(PATIENCE, send(cdp, "Page.getLayoutMetrics", Value::Null, Some(sid))).await;
    let size = |k: &str| asked.as_ref().ok()?.as_ref().ok()?.pointer(&format!("/cssLayoutViewport/{k}"))?.as_f64();
    let (Some(w), Some(h)) = (size("clientWidth"), size("clientHeight")) else { return Ok(()) };
    // Its scroll bars lie beside it.
    const BAR: f64 = 20.0;
    if x >= 0.0 && y >= 0.0 && x < w + BAR && y < h + BAR {
        return Ok(());
    }
    Err(format!("{NOT_TAKEN}({x},{y}) is outside what is shown of it, which is {w} wide and {h} high. Nothing was pressed; scroll there first"))
}

/// Marks what a press at this target is meant for, before the mouse sets off:
/// the element it names, or what lies at the point. `any`: it may be let go
/// elsewhere.
pub async fn listen(ctx: &ActionCtx, cdp: &CdpClient, sid: &str, t: &TargetArgs, x: f64, y: f64, any: bool) -> Option<Heard> {
    let inst = &ctx.instance;
    let node = t.index.and_then(|i| ctx.index.engine_node(u64::try_from(i).ok()?).ok());
    if let Some(n) = node.filter(|n| n.backend_node_id != 0) {
        let sid = session_for_node(&ctx.page, &n).await;
        let was = ctx.state.ext::<Meant>().take(n.backend_node_id);
        return Heard::node(cdp, inst, &sid, n.backend_node_id, was, false, any).await;
    }
    // A frame of another site listens for itself.
    let of_page = |p: &Option<String>| p.as_deref().is_none_or(|p| p == sid);
    if inst.targets().iter().any(|t| t.kind == "iframe" && of_page(&t.parent_session_id)) {
        let place = tokio::time::timeout(PATIENCE, on_top(inst, cdp, sid, x, y)).await.ok()??;
        if place.session != sid {
            return Heard::at(cdp, inst, &place.session, Some(&place.frame_id), place.at?, any).await;
        }
    }
    Heard::at(cdp, inst, sid, None, (x, y), any).await
}

/// Hears whether the page takes the button that is down between two calls.
#[derive(Default)]
struct Down(Mutex<Option<Heard>>);

/// Whoever listened so far, and who does from here on.
pub fn listening(state: &DaemonState, next: Option<Heard>) -> Option<Heard> {
    std::mem::replace(&mut *state.ext::<Down>().0.lock().unwrap(), next)
}

/// What the page took.
#[derive(Debug, Default)]
pub struct Taken {
    /// It has not answered yet.
    pub unanswered: bool,
    name: String,
    /// What it stands with, where there are several like it.
    pub row: String,
}

impl Taken {
    /// What the answer of an action says after a press.
    pub fn after(&self) -> String {
        let row = if self.row.is_empty() { String::new() } else { format!(" ({})", self.row) };
        let on = if self.name.is_empty() { String::new() } else { format!(" on \"{}\"{row}", self.name) };
        on + if self.unanswered { UNANSWERED } else { "" }
    }
}

/// The same where nobody may have listened.
pub async fn after(heard: Option<Heard>) -> Result<String, String> {
    match heard {
        Some(h) => Ok(h.taken(true).await?.after()),
        None => Ok(String::new()),
    }
}

/// Listens from here on until it is asked ([`Heard::taken`]) or dropped.
pub struct Heard {
    cdp: CdpClient,
    session: String,
    object: String,
    /// One element is meant, so its page has to hear something.
    one: bool,
    done: bool,
}

impl Drop for Heard {
    fn drop(&mut self) {
        if !self.done {
            let ask = json!({"functionDeclaration": "function () { this.end(); }", "objectId": self.object});
            let _ = self.cdp.begin("Runtime.callFunctionOn", ask, Some(&self.session));
        }
        let _ = self.cdp.begin("Runtime.releaseObject", json!({"objectId": self.object}), Some(&self.session));
    }
}

/// `now`, `was`: as the page calls them.
fn moved(done: &str, now: &str, was: &str) -> String {
    let was = if was.is_empty() { "what was there" } else { was };
    let what = match now {
        "gone" => format!("{was} is no longer on it"),
        "nothing" => format!("{was} is not there any more"),
        now => format!("{now} is there now, not {was}"),
    };
    format!("{MOVED}{done}: {what}. Look at the page as it is now and decide")
}

impl Heard {
    /// For a press on an element, or `typed` into it. `was`: as it was judged.
    pub async fn node(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str, node: i64, was: Option<Value>, typed: bool, any: bool) -> Option<Heard> {
        let args = [was.unwrap_or(Value::Null), json!(typed), json!(any)];
        let asked = async {
            match on_node(cdp, inst, sid, node, "mark(this, a, b, c)", &args, false).await {
                // Thrown away since: what it was finds it in the page.
                None if args[0].is_object() => in_world(cdp, inst, sid, None, &format!("mark(null, {}, {typed}, {any})", args[0]), false).await,
                r => r,
            }
        };
        let r = tokio::time::timeout(PATIENCE, asked).await.ok()??;
        Self::of(cdp, sid, &r, true)
    }

    /// For a press at a point of a page or frame.
    async fn at(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str, frame: Option<&str>, at: (f64, f64), any: bool) -> Option<Heard> {
        Self::evaluate(cdp, inst, sid, frame, &format!("at({}, {}, {any})", at.0, at.1)).await
    }

    /// For a text into whatever has the keyboard.
    pub async fn active(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str) -> Option<Heard> {
        Self::evaluate(cdp, inst, sid, None, "active()").await
    }

    async fn evaluate(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str, frame: Option<&str>, what: &str) -> Option<Heard> {
        // One that cannot be listened to is pressed all the same.
        Self::of(cdp, sid, &tokio::time::timeout(PATIENCE, in_world(cdp, inst, sid, frame, what, false)).await.ok()??, false)
    }

    fn of(cdp: &CdpClient, sid: &str, r: &Value, one: bool) -> Option<Heard> {
        if r.get("exceptionDetails").is_some() {
            return None;
        }
        let object = r.pointer("/result/objectId")?.as_str()?.to_string();
        Some(Heard { cdp: cdp.clone(), session: sid.to_string(), object, one, done: false })
    }

    /// `None`: no answer yet. Null: nothing to say, or the page went on to
    /// another.
    async fn ask(&self, what: &str) -> Option<Value> {
        let ask = json!({"functionDeclaration": format!("function () {{ return this.{what}(); }}"), "objectId": self.object, "returnByValue": true});
        let said = tokio::time::timeout(PATIENCE, send(&self.cdp, "Runtime.callFunctionOn", ask, Some(&self.session))).await.ok()?;
        Some(said.ok().and_then(|v| v.pointer("/result/value").cloned()).unwrap_or(Value::Null))
    }

    /// The object in the page that stands for what is meant, for a script
    /// that asks it `here()`.
    pub(crate) fn object(&self) -> &str {
        &self.object
    }

    /// Whether the page has drawn it anew since it was judged.
    pub async fn redrawn(&self) -> bool {
        self.ask("drew").await.is_some_and(|v| v == true)
    }

    /// Whether a press at a point still lands on what is meant: `there`,
    /// `anew` where it does on a page that draws itself anew, `moved` or
    /// `left`. `None`: no answer.
    pub(crate) async fn stays(&self, own: (f64, f64), corner: (f64, f64)) -> Option<String> {
        let ask = json!({"functionDeclaration": "function (x, y, bx, by) { return this.stays(x, y, bx, by); }", "objectId": self.object, "returnByValue": true,
            "arguments": [{"value": own.0}, {"value": own.1}, {"value": corner.0}, {"value": corner.1}]});
        let said = tokio::time::timeout(PATIENCE, send(&self.cdp, "Runtime.callFunctionOn", ask, Some(&self.session))).await.ok()?;
        // Its document is gone with it.
        Some(said.ok().and_then(|v| v.pointer("/result/value")?.as_str().map(String::from)).unwrap_or_else(|| "left".into()))
    }

    /// The node of what is meant, where the page has drawn it anew since.
    pub async fn next(&self) -> Option<i64> {
        let ask = json!({"functionDeclaration": "function () { return this.next(); }", "objectId": self.object});
        let asked = async {
            let r = send(&self.cdp, "Runtime.callFunctionOn", ask, Some(&self.session)).await.ok()?;
            node_of(&self.cdp, &self.session, &r).await
        };
        tokio::time::timeout(PATIENCE, asked).await.ok()?
    }

    /// Right before: `Err` where what is meant is another by now. `done`: what
    /// was not done then.
    pub async fn still(&self, done: &str) -> Result<(), String> {
        self.compared("again").await.map_or(Ok(()), |(now, was)| Err(moved(done, &now, &was)))
    }

    /// Whether the field that is meant has the keyboard.
    pub async fn focus(&self) -> Result<(), String> {
        let Some((now, was)) = self.compared("focus").await else { return Ok(()) };
        Err(match now.as_str() {
            "gone" => moved("typed", &now, &was),
            "nothing" => format!("{NOT_TYPED}{was} does not take the keyboard. Look at the page: what is written in may be another element, or need a click first"),
            _ => format!("{NOT_TYPED}the page gives the keyboard to {now}, not to {was}. If that is where the text goes, name it, or call input without a target"),
        })
    }

    /// What is there now and what was, where they differ.
    async fn compared(&self, what: &str) -> Option<(String, String)> {
        let v = self.ask(what).await?;
        Some((v[0].as_str()?.to_string(), v[1].as_str().unwrap_or("").to_string()))
    }

    fn stopped(said: &Value) -> Result<(), String> {
        let (now, was) = (said["stopped"].as_str().unwrap_or(""), said["was"].as_str().unwrap_or(""));
        if now.is_empty() {
            return Ok(());
        }
        // Where it could not be set up first, the page's own may have been.
        let late = if said["late"] == true { ". (This page was open before its listener was: one of the page's own may have heard it)" } else { "" };
        Err(moved("pressed", now, was) + late)
    }

    /// After the button went down, while it is held: only whether that came.
    pub async fn arrived(&self) -> Result<(), String> {
        match self.ask("say").await {
            Some(said) if said.is_object() => {
                Self::stopped(&said)?;
                if said["got"] == 0 { self.nothing(&said) } else { Ok(()) }
            }
            _ => Ok(()),
        }
    }

    /// The page heard nothing at all.
    fn nothing(&self, said: &Value) -> Result<(), String> {
        if self.one {
            return Err(format!("{NOT_TAKEN}the press did not arrive there. Look at the page before you press again"));
        }
        // A frame that cannot be listened to from here.
        if said["deaf"] == true {
            return Ok(());
        }
        Err(format!("{NOT_TAKEN}it shows no sign of the press. Look at it before you press again: it may have been received all the same"))
    }

    /// After the press: `Err` says why it counts for nothing. `answered`:
    /// whether the page did to the press itself, so that it has been heard by
    /// now if it came.
    pub async fn taken(mut self, answered: bool) -> Result<Taken, String> {
        let said = self.ask("end").await;
        self.done = said.is_some();
        let Some(said) = said else { return Ok(Taken { unanswered: true, ..Taken::default() }) };
        // The page went on to another: it plainly took it.
        if !said.is_object() {
            return Ok(Taken::default());
        }
        Self::stopped(&said)?;
        let text = |k: &str| said[k].as_str().unwrap_or("").to_string();
        let taken = Taken { unanswered: false, name: text("name"), row: text("row") };
        if said["got"] == 0 {
            if !answered {
                return Ok(Taken { unanswered: true, ..taken });
            }
            return self.nothing(&said).map(|()| taken);
        }
        if said["anew"] == true {
            return Err(format!("{NOT_TAKEN}it drew itself anew between press and release, so it got no whole click. Look whether anything happened; if not, press again"));
        }
        Ok(taken)
    }

    /// Writes a whole text into the field that is meant, in one turn of the
    /// page. What the field holds then; `None`: it has to be typed. `Err`:
    /// the field is another by now.
    pub async fn put(&self, text: &str) -> Result<Put, String> {
        let ask = json!({"functionDeclaration": "function (text) { return this.put(text); }", "objectId": self.object, "arguments": [{"value": text}], "returnByValue": true});
        let said = tokio::time::timeout(PATIENCE, send(&self.cdp, "Runtime.callFunctionOn", ask, Some(&self.session))).await;
        let said = said.ok().and_then(Result::ok).and_then(|v| v.pointer("/result/value").cloned()).unwrap_or(Value::Null);
        if let Some(now) = said[0].as_str() {
            return Err(moved("typed", now, said[1].as_str().unwrap_or("")));
        }
        Ok(match said["has"].as_str() {
            Some(has) => Put::Has(has.to_string()),
            None if said == 0 => Put::ByLetters,
            None => Put::Not,
        })
    }

    /// After a text that went in at once: whether a field got it at all.
    pub async fn put_in(&self) -> Result<(), String> {
        match self.ask("say").await.filter(Value::is_object) {
            Some(said) if said["wrote"] == 0 && said["stopped"] == "" => Err(moved("typed", "nothing", said["was"].as_str().unwrap_or(""))),
            _ => Ok(()),
        }
    }

    /// While a text is written: `Err` once a letter of it was meant for
    /// another field than has the keyboard. `of`: how many letters it has.
    pub async fn written(&self, of: usize) -> Result<(), String> {
        let Some(said) = self.ask("say").await.filter(Value::is_object) else { return Ok(()) };
        let now = said["stopped"].as_str().unwrap_or("");
        if now.is_empty() {
            return Ok(());
        }
        let was = said["was"].as_str().unwrap_or("");
        match said["keys"].as_u64().unwrap_or(0) {
            0 => Err(moved("typed", now, was)),
            n => {
                let now = if now == "nothing" { "nothing has the keyboard now".to_string() } else { format!("{now} has the keyboard now") };
                Err(format!("{MOVED_ON}{n} of {of} characters went into {was}, then {now}, and the rest was typed nowhere. Look at the field before you go on"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_side_is_whole() {
        assert!(setup().contains("\n(function hears(") && !setup().contains("= WHO;") && setup().contains("const who = "));
        assert!(at_start()["source"].as_str().unwrap().ends_with("!document.body)"));
    }

    #[test]
    fn what_is_said_when_the_page_moved() {
        let said = moved("pressed", "\"Accept\" (Request 40)", "\"Accept\" (Request 39)");
        assert!(said.starts_with("the page moved, nothing was pressed: \"Accept\" (Request 40) is there now, not \"Accept\" (Request 39)"), "{said}");
        assert!(has_moved(&said) && !has_moved(NOT_TAKEN));
        assert!(moved("typed", "gone", "\"Note 39\"").contains("\"Note 39\" is no longer on it"));
        let one = Taken { unanswered: false, name: "Accept".into(), row: "Request 39".into() };
        assert_eq!(one.after(), " on \"Accept\" (Request 39)");
        assert_eq!(Taken::default().after(), "");
    }
}
