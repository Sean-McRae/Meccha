//! What happened in every tab since an agent was last answered.
//!
//! An answer says how the page is now. What came and went while the agent
//! thought, or in a tab it does not work in, stands here: one record per
//! browser, fed by what Chrome tells of its tabs, dialogs, downloads and
//! sound, and by a script in every document that hears what Chrome does not
//! tell (`sees.js`, `asks.js`). Each agent has its own place in it, and the
//! next answer begins with what came after that. What only goes on is told
//! once, and what the answer itself says is not said again.
//!
//! The record only notes. It never acts on a page, asks no page anything
//! when an answer is due, and stands in memory alone. What stands in quotes
//! are a page's words.

use crate::cdp::{Event, EventFilter};
use crate::daemon_state::DaemonState;
use crate::dispatch::{Request, Response};
use crate::net::downloads::DownloadSignal;
use crate::pyfmt::py_str;
use crate::session::{tab_id, BrowserEvent, BrowserInstance, TargetInfo};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tokio::task::JoinSet;

const SEES_JS: &str = include_str!("sees.js");
const ASKS_JS: &str = include_str!("asks.js");
/// The world `sees.js` lives in, the one of the ear for presses.
const WORLD: &str = crate::input::heard::WORLD;
/// A document has as long as it stands to say something.
const FOR_GOOD: Duration = Duration::from_secs(30 * 24 * 3600);
/// What is kept, in entries and in characters; the oldest go.
const KEPT: usize = 5_000;
const KEPT_CHARS: usize = 2_000_000;
/// So much of one text, and of all of it, stands in an answer.
const TEXT: usize = 300;
const TOLD: usize = 2_500;
/// Later than this it is said how long ago something was.
const JUST: Duration = Duration::from_millis(1_500);

/// The call that shows what an answer leaves out.
pub const ALL: &str = "events";
/// How the part of an answer that says this begins.
pub const HEAD: &str = "Since the last answer:";

/// The name `asks.js` tells `sees.js` by: another one each time Meccha runs.
fn secret() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| format!("{:032x}", rand::random::<u128>()))
}

/// `sees.js` as it is run. Where it looks at the document already, it does
/// nothing.
fn sees() -> String {
    format!("({})(window, {})", SEES_JS.trim_end(), json!(secret()))
}

/// What a tab is set up with (`Page.addScriptToEvaluateOnNewDocument`).
pub(crate) fn at_start() -> [Value; 2] {
    let name = json!(secret());
    [
        json!({"source": sees(), "worldName": WORLD, "runImmediately": true}),
        json!({"source": format!("({})({name})", ASKS_JS.trim_end()), "runImmediately": true}),
    ]
}

/// What kind of thing an entry is, as far as telling it depends on that.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Kind {
    #[default]
    Plain,
    Opened,
    Closed,
    /// To this address.
    Went,
    Called,
    /// A download that began, and one that is over, by their name.
    Loads(String),
    Loaded(String),
    /// Goes on: told once under this name, until it is over.
    GoesOn(String),
    Over(String),
}

#[derive(Debug, Clone)]
struct Entry {
    n: u64,
    at: Instant,
    /// Empty: the browser itself.
    tab: String,
    kind: Kind,
    what: String,
    /// An answer that holds this has told it.
    known: String,
    times: usize,
}

#[derive(Debug, Clone, Default)]
struct Tab {
    title: String,
    url: String,
}

/// An agent's place in the record.
#[derive(Default)]
struct Reader {
    next: u64,
    told: HashSet<(String, String)>,
}

#[derive(Default)]
struct Inner {
    entries: VecDeque<Entry>,
    chars: usize,
    next: u64,
    /// Older ones that are not kept any more.
    lost: u64,
    tabs: HashMap<String, Tab>,
    readers: HashMap<String, Reader>,
}

/// See the module; [`DaemonState::ext`].
#[derive(Default)]
pub struct Record(Mutex<Inner>);

/// A page's words, on one line and with no quotes of their own.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.split_whitespace().collect::<Vec<_>>().join(" ").replace('"', "'"))
}

fn shortened(text: &str, most: usize) -> String {
    let n = text.chars().count();
    if n <= most {
        return text.to_string();
    }
    format!("{}… ({n} characters, {ALL} shows them)", text.chars().take(most).collect::<String>())
}

fn ago(at: Instant) -> String {
    match at.elapsed() {
        t if t < JUST => String::new(),
        t if t.as_secs() < 120 => format!(" ({:.0} s ago)", t.as_secs_f64()),
        t => format!(" ({} min ago)", t.as_secs() / 60),
    }
}

impl Inner {
    fn note(&mut self, tab: &str, kind: Kind, what: String, known: &str, times: usize) {
        // Said again before anybody was told: the same entry, once more.
        let read = self.readers.values().map(|r| r.next).max().unwrap_or(0);
        let again = |e: &&mut Entry| e.n >= read && e.tab == tab && e.kind == kind && e.what == what;
        if let Some(e) = self.entries.iter_mut().rev().take(50).find(again) {
            e.times += times;
            e.at = Instant::now();
            return;
        }
        let known: String = known.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
        self.chars += what.len();
        self.entries.push_back(Entry { n: self.next, at: Instant::now(), tab: tab.into(), kind, what, known, times });
        self.next += 1;
        while self.entries.len() > KEPT || self.chars > KEPT_CHARS {
            let Some(old) = self.entries.pop_front() else { break };
            self.chars -= old.what.len();
            self.lost += 1;
        }
    }

    /// `tab 3F2A "Inbox"`, or by its address where it has no title.
    fn named(&self, tab: &str) -> String {
        let t = self.tabs.get(tab).cloned().unwrap_or_default();
        let name = if t.title.is_empty() { t.url } else { t.title };
        let name = if name.chars().count() > 60 { format!("{}…", name.chars().take(60).collect::<String>()) } else { name };
        if name.is_empty() { format!("tab {}", tab_id(tab)) } else { format!("tab {} {}", tab_id(tab), quoted(&name)) }
    }

    fn since(&mut self, who: &str, here: Option<&str>, others: &HashSet<String>, answer: &str) -> Option<(String, Vec<String>)> {
        let end = self.next;
        let mut reader = self.readers.remove(who).unwrap_or(Reader { next: end, ..Reader::default() });
        let from = std::mem::replace(&mut reader.next, end);
        let new: Vec<&Entry> = self.entries.iter().filter(|e| e.n >= from).collect();
        let first = self.entries.front().map_or(end, |e| e.n);
        let gone = first.saturating_sub(from);
        // What a tab is by now stands in its name.
        let moved: HashSet<&str> = new.iter().filter(|e| matches!(e.kind, Kind::Opened | Kind::Went)).map(|e| e.tab.as_str()).collect();
        let opened: HashSet<&str> = new.iter().filter(|e| e.kind == Kind::Opened).map(|e| e.tab.as_str()).collect();
        let loaded: HashSet<&str> = new.iter().filter_map(|e| match &e.kind { Kind::Loaded(name) => Some(name.as_str()), _ => None }).collect();
        let mut last_went: HashMap<&str, (u64, usize)> = HashMap::new();
        for e in new.iter().filter(|e| e.kind == Kind::Went) {
            let w = last_went.entry(&e.tab).or_default();
            *w = (e.n, w.1 + e.times);
        }
        let mut lines: Vec<String> = Vec::new();
        let mut sources: Vec<String> = Vec::new();
        let (mut elsewhere, mut whose) = (0, HashSet::new());
        for e in &new {
            let is_here = here == Some(e.tab.as_str());
            let key = |name: &String| (e.tab.clone(), name.clone());
            let fresh = match &e.kind {
                Kind::GoesOn(name) => reader.told.insert(key(name)),
                Kind::Over(name) => reader.told.remove(&key(name)),
                _ => true,
            };
            if e.kind == Kind::Went {
                // Another page: what went on in the last one is over.
                reader.told.retain(|(tab, _)| *tab != e.tab);
            }
            let known = e.known.chars().count() > 3 && answer.contains(&e.known);
            let implied = match &e.kind {
                Kind::Opened => is_here,
                Kind::Went => opened.contains(e.tab.as_str()) || last_went.get(e.tab.as_str()).is_some_and(|(n, _)| *n != e.n),
                Kind::Called => moved.contains(e.tab.as_str()),
                Kind::Loads(name) => loaded.contains(name.as_str()),
                _ => false,
            };
            if !fresh || known || implied || self.tabs.get(&e.tab).is_some_and(|t| crate::beside::rests(&t.url)) {
                continue;
            }
            if others.contains(&e.tab) && !is_here {
                elsewhere += e.times;
                whose.insert(e.tab.as_str());
                continue;
            }
            let place = match e.tab.as_str() {
                "" => "the browser".into(),
                _ if is_here => "this tab".into(),
                tab => self.named(tab),
            };
            let mut line = format!("- {place}: {}", shortened(&e.what, TEXT));
            match last_went.get(e.tab.as_str()).filter(|_| e.kind == Kind::Went) {
                Some((_, 1)) => {}
                Some((_, n)) => line += &format!(", after {} other addresses", n - 1),
                None if e.times > 1 => line += &format!(" ({} times)", e.times),
                None => {}
            }
            line += &ago(e.at);
            lines.push(line);
            if let Some(url) = self.tabs.get(&e.tab).map(|t| t.url.clone()).filter(|u| !u.is_empty() && !sources.contains(u)) {
                sources.push(url);
            }
        }
        self.readers.insert(who.into(), reader);
        // The newest stand in the answer, whatever came before them.
        let mut room = TOLD;
        let fits = lines.iter().rev().take_while(|l| { let ok = l.len() < room; room = room.saturating_sub(l.len()); ok }).count();
        let left = lines.len() - fits + gone as usize;
        let mut out: Vec<String> = Vec::new();
        if left > 0 {
            out.push(format!("… {left} more before these ({ALL} shows them)"));
        }
        out.extend(lines.split_off(lines.len() - fits));
        if elsewhere > 0 {
            let tabs = if whose.len() == 1 { "a tab that another agent works".into() } else { format!("{} tabs that other agents work", whose.len()) };
            out.push(format!("… {elsewhere} more in {tabs} in ({ALL} shows them)"));
        }
        (!out.is_empty()).then(|| (format!("{HEAD}\n{}", out.join("\n")), sources))
    }
}

impl Record {
    fn note(&self, tab: &str, kind: Kind, what: impl Into<String>, known: &str) {
        self.0.lock().unwrap().note(tab, kind, what.into(), known, 1);
    }

    /// A dialog in a tab: what it said, and what became of it.
    pub(crate) fn dialog(&self, tab: &str, kind: &str, message: &str, how: &str) {
        self.note(tab, Kind::Plain, format!("{kind} dialog {}{how}", quoted(message)), message);
    }

    /// An error a page reports again and again is told once, with how often.
    pub(crate) fn error(&self, tab: &str, said: &str) {
        let first = said.lines().next().unwrap_or("");
        self.note(tab, Kind::GoesOn(format!("error {said}")), format!("reports an error: {} (console lists all)", quoted(first)), first);
    }

    /// Not told any more: this agent is done.
    pub fn forget(&self, who: &str) {
        self.0.lock().unwrap().readers.remove(who);
    }

    /// The tab was looked at: what it is called, and where it is.
    fn tab(&self, info: &TargetInfo) {
        let mut inner = self.0.lock().unwrap();
        let new = !inner.tabs.contains_key(&info.target_id);
        let t = inner.tabs.entry(info.target_id.clone()).or_default();
        let went = !new && t.url != info.url && !info.url.is_empty() && info.url != "about:blank";
        if t.url != info.url {
            t.title = info.title.clone();
        }
        t.url = info.url.clone();
        if went {
            inner.note(&info.target_id, Kind::Went, format!("went to {}", info.url), &info.url, 1);
        }
    }

    /// What `sees.js` tells of a document. `within`: it is a frame of this
    /// site in the tab.
    fn heard(&self, tab: &str, within: Option<&str>, said: &str) {
        let Ok((notes, more)) = serde_json::from_str::<(Vec<(String, String, usize)>, usize)>(said) else { return };
        let mut inner = self.0.lock().unwrap();
        // The start screen is Meccha's own.
        if inner.tabs.get(tab).is_some_and(|t| t.url == "about:blank" || t.url.is_empty()) {
            return;
        }
        let at = within.map(|site| format!(" (in the frame of {site})")).unwrap_or_default();
        for (what, text, times) in notes {
            let q = quoted(&text);
            let goes_on = |name: &str| Kind::GoesOn(format!("{name}{at}"));
            let (kind, words) = match what.as_str() {
                "name" | "title" | "names" if within.is_some() => continue,
                "name" | "title" | "names" => {
                    inner.tabs.entry(tab.into()).or_default().title = text.clone();
                    match what.as_str() {
                        "name" => continue,
                        "title" => (Kind::Called, format!("now called {q}")),
                        _ => (goes_on("title"), format!("its title changes all the time, now {q} (goes on)")),
                    }
                }
                "went" => (Kind::Plain, format!("came and went: {q}")),
                "churns" => (goes_on("text"), format!("a text there changes all the time, now {q} (goes on)")),
                "sound" => (goes_on(&format!("sound {text}")), format!("plays sound: {q} (goes on)")),
                "silent" => (Kind::Over(format!("sound {text}{at}")), format!("sound has ended: {q}")),
                "asks" => (Kind::Plain, format!("asks for {text}")),
                "notice" => (Kind::Plain, format!("sends a notification: {q}")),
                _ => continue,
            };
            inner.note(tab, kind, words + &at, &text, times);
        }
        if more > 0 {
            inner.note(tab, Kind::Plain, format!("{more} more texts came and went, too many to keep{at}"), "", 1);
        }
    }
}

/// What happened since `who` was last answered, for an answer that says
/// `answer`. `others`: the tabs other agents work in, which are only counted.
pub fn since(state: &DaemonState, who: &str, others: &HashSet<String>, answer: &str) -> Option<String> {
    let here = state.instance()?.focused_target();
    let told = state.ext::<Record>().0.lock().unwrap().since(who, here.as_deref(), others, answer);
    let (text, sources) = told?;
    crate::net::report_provenance(state, "GET /events", sources);
    Some(text)
}

/// `GET /events`: the whole record, or its last `n`.
pub async fn events(state: Arc<DaemonState>, req: Request) -> crate::net::ReadResult {
    if state.instance().is_none() {
        return Ok(crate::net::no_session());
    }
    let n = req.query_get("n").and_then(|n| n.trim().parse::<usize>().ok()).filter(|n| *n > 0).unwrap_or(KEPT);
    let record = state.ext::<Record>();
    let inner = record.0.lock().unwrap();
    let skipped = inner.entries.len().saturating_sub(n);
    let all: Vec<Value> = inner
        .entries
        .iter()
        .skip(skipped)
        .map(|e| {
            let mut v = json!({"ago_s": e.at.elapsed().as_secs(), "where": if e.tab.is_empty() { "the browser".into() } else { inner.named(&e.tab) }, "what": e.what});
            if e.times > 1 {
                v["times"] = json!(e.times);
            }
            v
        })
        .collect();
    let sources = inner.tabs.values().map(|t| t.url.clone()).filter(|u| !u.is_empty()).collect();
    let mut out = json!({"events": all});
    let before = inner.lost as usize + skipped;
    if before > 0 {
        out["earlier"] = json!(if skipped > 0 { format!("{before} more (events without n shows those kept)") } else { format!("{before} more are not kept any longer") });
    }
    drop(inner);
    crate::net::report_provenance(&state, "GET /events", sources);
    Ok(Response::ok(out))
}

/// A player of sound Chrome tells of, or a page's own synthesizer.
#[derive(Default)]
struct Player {
    tab: String,
    url: String,
    has_sound: bool,
    plays: bool,
    told: bool,
    /// It has begun, and whether it stands in the page is not known yet.
    begins: bool,
}

/// What stands in no page and is still heard ([`Player`]), by its id.
#[derive(Default)]
struct Players {
    all: HashMap<String, Player>,
    /// The media that stand in a page: `sees.js` knows those better.
    in_page: HashSet<String>,
}

/// By then a page has said which media stand in it.
const SETTLED: Duration = Duration::from_millis(500);

impl Players {
    /// Whether a player began or ended to be heard since it was last asked.
    fn tell(&mut self, record: &Record, id: &str) {
        let Some(p) = self.all.get_mut(id).filter(|p| !p.begins && p.plays != p.told) else { return };
        if !p.has_sound || self.in_page.contains(&p.url) {
            return;
        }
        p.told = p.plays;
        let name = format!("player {id}");
        if p.plays {
            record.note(&p.tab, Kind::GoesOn(name), "plays sound from a script (goes on)", "");
        } else {
            record.note(&p.tab, Kind::Over(name), "sound has ended", "");
        }
    }

    /// One that began a moment ago, also where it is over by now.
    fn began(&mut self, record: &Record, id: &str) {
        let Some(p) = self.all.get_mut(id) else { return };
        let plays = std::mem::replace(&mut p.plays, true);
        p.begins = false;
        self.tell(record, id);
        if let Some(p) = self.all.get_mut(id) {
            p.plays = plays;
        }
        self.tell(record, id);
    }

    /// The player to look at again when its page has [`SETTLED`].
    fn media(&mut self, record: &Record, tab: &str, ev: &Event) -> Option<String> {
        let p = &ev.params;
        let word = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        match ev.method.as_str() {
            "Media.playerPropertiesChanged" | "Media.playerEventsAdded" => {
                let id = word(p, "playerId");
                let player = self.all.entry(id.clone()).or_default();
                player.tab = tab.into();
                let mut begins = false;
                for x in p["properties"].as_array().into_iter().flatten().filter(|x| x["name"] == "kAudioTracks") {
                    player.has_sound = word(x, "value").len() > 2;
                }
                for x in p["events"].as_array().into_iter().flatten() {
                    let e: Value = serde_json::from_str(&word(x, "value")).unwrap_or_default();
                    match e["event"].as_str().unwrap_or("") {
                        "kLoad" => player.url = word(&e, "url"),
                        "kPlay" => (player.plays, begins) = (true, !player.told && !player.begins),
                        "kPause" | "kEnded" | "kWebMediaPlayerDestroyed" => player.plays = false,
                        _ => {}
                    }
                }
                player.begins |= begins;
                self.tell(record, &id);
                return begins.then_some(id);
            }
            "WebAudio.contextCreated" | "WebAudio.contextChanged" => {
                let c = &p["context"];
                if c["contextType"] == "realtime" {
                    let id = word(c, "contextId");
                    let player = self.all.entry(id.clone()).or_default();
                    player.tab = tab.into();
                    player.plays = c["contextState"] == "running";
                    self.tell(record, &id);
                }
            }
            // One that has nothing to play is silent.
            "WebAudio.audioNodeCreated" => {
                let node = &p["node"];
                let id = word(node, "contextId");
                if node["nodeType"].as_str().is_some_and(|t| t.contains("Source") || t.contains("Oscillator") || t.contains("Worklet") || t.contains("Processor")) {
                    if let Some(player) = self.all.get_mut(&id).filter(|p| !p.has_sound) {
                        player.has_sound = true;
                        self.tell(record, &id);
                    }
                }
            }
            "WebAudio.contextWillBeDestroyed" => self.ends(record, &word(p, "contextId")),
            _ => {}
        }
        None
    }

    fn ends(&mut self, record: &Record, id: &str) {
        if let Some(p) = self.all.get_mut(id) {
            p.plays = false;
        }
        self.tell(record, id);
        self.all.remove(id);
    }

    /// The tab has another document, or is gone.
    fn left(&mut self, record: &Record, tab: &str) {
        let of: Vec<String> = self.all.iter().filter(|(_, p)| p.tab == tab).map(|(id, _)| id.clone()).collect();
        for id in of {
            self.ends(record, &id);
        }
    }
}

/// What a document has to say, for as long as it stands.
async fn listen(record: Arc<Record>, players: Arc<Mutex<Players>>, inst: Weak<BrowserInstance>, session: String, frame: String, tab: String, within: Option<String>) {
    let Some(cdp) = inst.upgrade().map(|i| i.cdp().clone()) else { return };
    let world = json!({"frameId": frame, "worldName": WORLD});
    let Ok(world) = cdp.send("Page.createIsolatedWorld", world, Some(&session)).await else { return };
    let here = json!({"expression": format!("{};1", sees()), "contextId": world["executionContextId"]});
    if cdp.send("Runtime.evaluate", here, Some(&session)).await.is_err() {
        return;
    }
    let ask = json!({"expression": "mecchaSees.next()", "contextId": world["executionContextId"], "awaitPromise": true, "returnByValue": true});
    loop {
        let said = cdp.send_timeout("Runtime.evaluate", ask.clone(), Some(&session), FOR_GOOD).await;
        let Some(said) = said.ok().and_then(|r| r.pointer("/result/value").and_then(Value::as_str).map(str::to_string)).filter(|s| !s.is_empty()) else { return };
        if let Ok((notes, _)) = serde_json::from_str::<(Vec<(String, String, usize)>, usize)>(&said) {
            players.lock().unwrap().in_page.extend(notes.into_iter().filter(|(what, ..)| what == "media").map(|(_, url, _)| url));
        }
        record.heard(&tab, within.as_deref(), &said);
    }
}

fn site(url: &str) -> Option<String> {
    let host = url.split_once("://")?.1.split(['/', '?', '#']).next()?;
    (!host.is_empty()).then(|| host.to_string())
}

/// Keep the record of `inst` for as long as the returned task runs.
pub(crate) fn follow(state: &DaemonState, inst: &Arc<BrowserInstance>, mut downloads: broadcast::Receiver<DownloadSignal>) -> tokio::task::JoinHandle<()> {
    let record = state.ext::<Record>();
    {
        // Another browser: what happened in the last one is over.
        let mut inner = record.0.lock().unwrap();
        (inner.entries, inner.chars, inner.lost, inner.tabs) = Default::default();
    }
    let mut events = inst.cdp().subscribe(EventFilter::methods([
        "Target.targetCreated",
        "Target.targetInfoChanged",
        "Target.targetDestroyed",
        "Inspector.targetCrashed",
        "Page.frameNavigated",
        "Media.playerPropertiesChanged",
        "Media.playerEventsAdded",
        "WebAudio.contextCreated",
        "WebAudio.contextChanged",
        "WebAudio.contextWillBeDestroyed",
        "WebAudio.audioNodeCreated",
    ]));
    let mut attached = inst.events();
    let weak = Arc::downgrade(inst);
    let known: Vec<TargetInfo> = inst.registry().snapshot();
    tokio::spawn(async move {
        let players: Arc<Mutex<Players>> = Arc::default();
        // Ends with this task.
        let mut ears: JoinSet<()> = JoinSet::new();
        let mut files: HashMap<String, String> = HashMap::new();
        let hear = |ears: &mut JoinSet<()>, session: &str, frame: &str, within: Option<String>| {
            let Some(tab) = weak.upgrade().and_then(|i| crate::input::dialogs::tab_of(&i, session)) else { return };
            while ears.try_join_next().is_some() {}
            ears.spawn(listen(record.clone(), players.clone(), weak.clone(), session.into(), frame.into(), tab, within));
        };
        for t in known {
            if t.is_page() {
                record.tab(&t);
            }
            if let (Some(session), true) = (&t.session_id, matches!(t.kind.as_str(), "page" | "iframe")) {
                hear(&mut ears, session, &t.target_id, if t.is_page() { None } else { site(&t.url) });
            }
        }
        loop {
            tokio::select! {
                ev = events.recv() => {
                    let Some(ev) = ev else { return };
                    let p = &ev.params;
                    match ev.method.as_str() {
                        "Target.targetCreated" | "Target.targetInfoChanged" => {
                            let Some(info) = p.get("targetInfo").and_then(TargetInfo::from_cdp).filter(TargetInfo::is_page) else { continue };
                            let new = ev.method == "Target.targetCreated" && !record.0.lock().unwrap().tabs.contains_key(&info.target_id);
                            record.tab(&info);
                            if new {
                                record.note(&info.target_id, Kind::Opened, "opened", &tab_id(&info.target_id));
                            }
                        }
                        "Target.targetDestroyed" => {
                            let id = p["targetId"].as_str().unwrap_or("");
                            if record.0.lock().unwrap().tabs.contains_key(id) {
                                players.lock().unwrap().left(&record, id);
                                record.note(id, Kind::Closed, "closed", "");
                            }
                        }
                        method => {
                            let Some(session) = ev.session_id.as_deref() else { continue };
                            let Some(tab) = weak.upgrade().and_then(|i| crate::input::dialogs::tab_of(&i, session)) else { continue };
                            match method {
                                "Inspector.targetCrashed" => record.note(&tab, Kind::Plain, "crashed: its page is gone", ""),
                                "Page.frameNavigated" => {
                                    let f = &p["frame"];
                                    let id = f["id"].as_str().unwrap_or("");
                                    if id == tab {
                                        players.lock().unwrap().left(&record, &tab);
                                    }
                                    hear(&mut ears, session, id, if id == tab { None } else { f["url"].as_str().and_then(site) });
                                }
                                _ => {
                                    let begins = players.lock().unwrap().media(&record, &tab, &ev);
                                    if let Some(id) = begins {
                                        let (players, record) = (players.clone(), record.clone());
                                        ears.spawn(async move {
                                            tokio::time::sleep(SETTLED).await;
                                            players.lock().unwrap().began(&record, &id);
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                // One whose document came before anybody listened to it.
                ev = attached.recv() => match ev {
                    Ok(BrowserEvent::TargetAttached { target, session_id }) if matches!(target.kind.as_str(), "page" | "iframe") => {
                        hear(&mut ears, &session_id, &target.target_id, if target.is_page() { None } else { site(&target.url) });
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                    _ => {}
                },
                sig = downloads.recv() => {
                    let word = |i: &Value, k: &str| i.get(k).map(py_str).unwrap_or_default();
                    match sig {
                        Ok(DownloadSignal::Start(i)) => {
                            let name = word(&i, "suggested_filename");
                            files.insert(word(&i, "guid"), name.clone());
                            record.note("", Kind::Loads(name.clone()), format!("download of {} began", quoted(&name)), &name);
                        }
                        Ok(DownloadSignal::Progress(i)) if word(&i, "state") == "canceled" => {
                            if let Some(name) = files.remove(&word(&i, "guid")) {
                                record.note("", Kind::Loaded(name.clone()), format!("download of {} was broken off", quoted(&name)), "");
                            }
                        }
                        Ok(DownloadSignal::Complete(i)) => {
                            let (name, path) = (files.remove(&word(&i, "guid")).unwrap_or_default(), word(&i, "path"));
                            if !path.is_empty() {
                                record.note("", Kind::Loaded(name), format!("downloaded {path}"), &path);
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => return,
                        _ => {}
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(r: &Record, who: &str, here: &str, answer: &str) -> String {
        r.0.lock().unwrap().since(who, Some(here), &HashSet::from(["OTHER".to_string()]), answer).map(|(t, _)| t).unwrap_or_default()
    }

    fn page(r: &Record, id: &str, url: &str, title: &str) {
        r.tab(&TargetInfo::from_cdp(&json!({"targetId": id, "type": "page", "url": url, "title": title})).unwrap());
    }

    #[test]
    fn each_agent_is_told_once_what_came_after_its_last_answer() {
        let r = Record::default();
        page(&r, "AAAA1111", "https://a.test/", "Desk");
        page(&r, "BBBB2222", "https://b.test/", "Inbox");
        r.note("BBBB2222", Kind::Plain, "of before", "");
        assert_eq!(told(&r, "a", "AAAA1111", "") + &told(&r, "b", "AAAA1111", ""), "", "a new one begins at the end");
        r.dialog("BBBB2222", "alert", "Server \"two\"\nrestarts", ", answered OK");
        r.dialog("BBBB2222", "alert", "Server \"two\"\nrestarts", ", answered OK");
        r.heard("BBBB2222", None, r#"[[["title","Inbox (3)",1],["went","Hello",1]],0]"#);
        let a = told(&r, "a", "AAAA1111", "");
        assert_eq!(a, "Since the last answer:\n- tab 2222 \"Inbox (3)\": alert dialog \"Server 'two' restarts\", answered OK (2 times)\n- tab 2222 \"Inbox (3)\": now called \"Inbox (3)\"\n- tab 2222 \"Inbox (3)\": came and went: \"Hello\"");
        assert_eq!(told(&r, "a", "AAAA1111", ""), "");
        assert!(told(&r, "b", "BBBB2222", "").contains("- this tab: came and went: \"Hello\""), "its own place");
    }

    #[test]
    fn what_goes_on_is_told_once_and_again_when_it_is_over() {
        let r = Record::default();
        page(&r, "AAAA1111", "https://a.test/", "");
        told(&r, "a", "AAAA1111", "");
        let hears = |what: &str| r.heard("AAAA1111", None, &format!(r#"[[["{what}","Song",1]],0]"#));
        hears("sound");
        assert!(told(&r, "a", "", "").ends_with("tab 1111 \"https://a.test/\": plays sound: \"Song\" (goes on)"));
        hears("sound");
        assert_eq!(told(&r, "a", "", ""), "");
        hears("silent");
        assert!(told(&r, "a", "", "").ends_with("sound has ended: \"Song\""));
        hears("sound");
        assert!(told(&r, "a", "", "").contains("plays sound"));
        for _ in 0..40 {
            r.error("AAAA1111", "TypeError: x\n    at a.js:1");
        }
        assert!(told(&r, "a", "", "").contains("reports an error: \"TypeError: x\" (console lists all) (40 times)"));
        r.error("AAAA1111", "TypeError: x\n    at a.js:1");
        assert_eq!(told(&r, "a", "", ""), "");
        page(&r, "AAAA1111", "https://a.test/two", "");
        r.error("AAAA1111", "TypeError: x\n    at a.js:1");
        assert!(told(&r, "a", "", "").contains("reports an error"), "another page");
    }

    #[test]
    fn nothing_is_said_twice_and_nothing_left_out_unsaid() {
        let r = Record::default();
        page(&r, "AAAA1111", "https://a.test/", "Desk");
        told(&r, "a", "AAAA1111", "");
        // The answer has it.
        r.heard("AAAA1111", None, r#"[[["went","Saved for later",1]],0]"#);
        assert_eq!(told(&r, "a", "AAAA1111", "gone: Saved for later"), "");
        // A tab that opened and went on is named by what it is now.
        page(&r, "CCCC3333", "about:blank", "");
        r.note("CCCC3333", Kind::Opened, "opened", "3333");
        page(&r, "CCCC3333", "https://c.test/", "Offer");
        r.heard("CCCC3333", None, r#"[[["title","Offer!",1]],0]"#);
        assert_eq!(told(&r, "a", "AAAA1111", ""), "Since the last answer:\n- tab 3333 \"Offer!\": opened");
        for i in 0..3 {
            page(&r, "CCCC3333", &format!("https://c.test/{i}"), "Offer");
        }
        assert!(told(&r, "a", "AAAA1111", "").ends_with("went to https://c.test/2, after 2 other addresses"));
        r.note("", Kind::Loads("a.zip".into()), "download of \"a.zip\" began", "a.zip");
        r.note("", Kind::Loaded("a.zip".into()), "downloaded /tmp/a.zip", "/tmp/a.zip");
        assert_eq!(told(&r, "a", "AAAA1111", ""), "Since the last answer:\n- the browser: downloaded /tmp/a.zip");
        // Tabs of other agents are counted, a long list says how much is missing.
        r.note("OTHER", Kind::Plain, "came and went: \"x\"", "");
        assert_eq!(told(&r, "a", "AAAA1111", ""), "Since the last answer:\n… 1 more in a tab that another agent works in (events shows them)");
        for i in 0..100 {
            r.note("CCCC3333", Kind::Plain, format!("came and went: \"{i} {}\"", "x".repeat(400)), "");
        }
        let out = told(&r, "a", "AAAA1111", "");
        assert!(out.len() < 3_500 && out.contains(" more before these (events shows them)\n") && out.contains("characters, events shows them)"), "{out}");
        assert!(out.lines().last().unwrap().contains("\"99 "), "the newest are told: {out}");
    }
}
