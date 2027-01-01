//! `listen`, an action of `Computer`: what the computer plays, as words with
//! their times and as facts. The hearing itself is the crate `meccha-ears`,
//! which cannot open a microphone; here is what a call means, whom the
//! person is asked about, and what the answer says.
//!
//! `Computer` hands a call over with what it knows of the desktop:
//! [`placed`] before the person is asked, [`run`] after.
//!
//! What the agent wants to be told of (`tell`) goes to its inbox from the
//! very thread that hears it. It only wakes the agent, which hears, judges
//! and acts itself.

use super::{registry, so_far, AppState, ToolContext, ToolOutcome};
use crate::permissions::Decision;
use meccha_ears::{letters, say, Listening, Options, Side, Step, Target, What as Happened};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

const TOOL: &str = "Computer";
const PROGRAM: &str = "program";
/// Rules and grants name what is heard like a program that is acted in:
/// `Computer(sound of Firefox)`.
pub const SOUND_OF: &str = "sound of ";
/// Put on a call by [`placed`] alone: why nobody has to be asked.
const FREE: &str = "heard";
/// Put on a call by [`placed`] alone: other people are heard too.
const PEOPLE: &str = "people";
const ALL: &str = "everything this computer plays";
const OWN: &str = "Meccha's browser";
/// So long without a sound is quiet, in seconds: once the program has closed
/// its sound, and while it may only be a pause.
const QUIET: (f64, f64) = (1.5, 4.0);
/// So long nothing came although it may still play: more waiting does not
/// tell whether that is quiet.
const UNSURE: f64 = 10.0;
/// How long a call listens that says neither how long nor until when.
const SECONDS: f64 = 10.0;
/// How long it waits for something to begin at all, or for words.
const PATIENCE: f64 = 60.0;
/// How long a turn stays open for what the agent wants to be told of, when
/// nothing of it comes. Then it is told so, and decides anew.
const OPEN: f64 = 600.0;
/// The most of one message from the inbox; the whole is in a file then.
const SHOWN: usize = 4_000;

/// The parameters it adds, as `Computer`'s table takes them.
pub const SAID: &[(&str, &str, &str)] = &[
    ("program", "string", "listen: whose sound, e.g. \"Firefox\"."),
    ("until", "string", "listen: quiet, sound, start, stop, beep, louder, quieter, left, right, again, or words that are said."),
    ("tell", "string", "listen: the same, told to you the moment it comes while you go on; \"words\" to read along."),
    ("on", "boolean", "listen: true starts and goes on, false ends."),
    ("words", "boolean", "listen: false writes no words down."),
    ("keep", "string", "listen: also save the sound to this file."),
];

/// What is known of the desktop when a call comes.
#[derive(Clone, Debug, Default)]
pub struct Desktop {
    /// The program of the window the call names.
    pub program: Option<String>,
    /// The open windows: program and title.
    pub windows: Vec<(String, String)>,
}

/// Whether it goes on beside other actions.
fn goes_on(input: &Value) -> bool {
    match input.get("on") {
        Some(Value::Bool(on)) => *on,
        _ => !kinds(input.get("tell")).is_empty(),
    }
}

/// Whether a call of `Computer` is for this file.
pub fn is(input: &Value) -> bool {
    match input.get("action").and_then(Value::as_str).unwrap_or("").trim().to_lowercase().as_str() {
        "listen" | "hear" => true,
        "wait" => input.get("until").is_some_and(|u| u.is_string() || u.is_array()),
        _ => false,
    }
}

// ── Listenings that go on ───────────────────────────────────────────────

struct Going {
    name: String,
    listening: Arc<Listening>,
    /// Others in a call are heard.
    people: bool,
    /// By a helper of the agent the person talks with.
    helper: bool,
    teller: Option<Arc<Teller>>,
}

static GOING: Mutex<Option<HashMap<String, Vec<Going>>>> = Mutex::new(None);

fn going() -> MutexGuard<'static, Option<HashMap<String, Vec<Going>>>> {
    GOING.lock().unwrap_or_else(|p| p.into_inner())
}

/// The one on `name`, or the latest where no name is given.
fn on(session: &str, name: Option<&str>) -> Option<(String, Arc<Listening>, bool)> {
    let all = going();
    let mine = all.as_ref()?.get(session)?;
    let found = mine.iter().rev().find(|g| name.is_none_or(|n| g.name == n))?;
    Some((found.name.clone(), found.listening.clone(), found.people))
}

fn forget(session: &str, name: &str) {
    if let Some(mine) = going().as_mut().and_then(|all| all.get_mut(session)) {
        mine.retain(|g| g.name != name);
    }
}

/// What this agent hears just now.
pub fn now(session: &str) -> Vec<String> {
    let all = going();
    all.iter().filter_map(|a| a.get(session)).flatten().filter(|g| g.listening.is_on()).map(|g| g.name.clone()).collect()
}

/// The same with what its helpers hear, for the state line: "Firefox".
pub fn now_here(session: &str) -> Vec<String> {
    let all = going();
    let mut names: Vec<String> = all.iter().flatten().flat_map(|(s, mine)| mine.iter().filter(move |g| s == session || g.helper)).filter(|g| g.listening.is_on()).map(|g| g.name.clone()).collect();
    names.sort();
    names.dedup();
    names
}

/// The last words `session` hears of what is played, if it listens.
pub(super) fn latest(session: &str) -> Option<String> {
    on(session, None).filter(|(_, listening, _)| listening.is_on()).and_then(|(_, listening, _)| listening.latest())
}

/// Those of [`now_here`] of whom nothing is heard yet, because the system has
/// not opened the sound: macOS may wait for the person's answer.
pub fn waits_here(session: &str) -> Vec<String> {
    let mut names = now_here(session);
    let all = going();
    let heard: Vec<&Going> = all.iter().flatten().flat_map(|(s, mine)| mine.iter().filter(move |g| s == session || g.helper)).filter(|g| g.listening.is_on() && !g.listening.waits()).collect();
    names.retain(|name| heard.iter().all(|g| g.name != *name));
    names
}

/// Whether this agent wants to be told of something that may still come.
pub fn awaits(session: &str) -> bool {
    let all = going();
    let mine = all.as_ref().and_then(|a| a.get(session));
    // Not of a listening that waits for the system: that may take the person
    // an hour, and its beginning is told by itself.
    mine.into_iter().flatten().any(|g| g.listening.is_on() && !g.listening.waits() && g.teller.as_ref().is_some_and(|t| t.lock().open))
}

/// The agent's work ends: nothing is heard any more, and what was not told
/// yet is gone with its files. Gives what was heard.
pub fn leave(session: &str) -> Vec<String> {
    let gone = going().as_mut().and_then(|all| all.remove(session)).unwrap_or_default();
    asked().retain(|(s, _, _)| s != session);
    let names = gone.iter().map(|g| g.name.clone()).collect();
    for one in &gone {
        one.listening.follow(None);
        // A call that still waits may hold it: the sound ends all the same.
        one.listening.end();
        registry::drop_live(session, &source(&one.name));
    }
    for_hands(session);
    registry::bump();
    names
}

/// The person's stop: nothing is heard any more, by a helper neither, and
/// the agents read why.
pub fn stop(session: &str) {
    let helpers: Vec<String> = going().iter().flatten().filter(|(s, mine)| *s != session && mine.iter().any(|g| g.helper)).map(|(s, _)| s.clone()).collect();
    for one in helpers.iter().map(String::as_str).chain([session]) {
        for name in leave(one) {
            registry::post_notice(one, format!("<monitor-event id=\"{}\">\nThe person ended the listening to {name}.\n</monitor-event>", source(&name).replace('"', "'")));
        }
    }
}

/// Meccha ends.
pub fn close_all() {
    let all = going().take();
    for one in all.iter().flatten().flat_map(|(_, mine)| mine) {
        one.listening.close();
    }
}

// ── Who is heard ────────────────────────────────────────────────────────

struct What {
    target: Target,
    /// As the person knows it.
    name: String,
    people: bool,
    /// A page in Meccha's own browser, which it opened itself.
    own: bool,
    /// It is heard already.
    going: bool,
}

/// Programs in which people talk with each other.
const CALLS: &[&str] = &[
    "zoom", "teams", "webex", "skype", "facetime", "discord", "whatsapp", "telegram", "slack", "messenger", "gotomeeting", "jitsi", "viber", "wechat", "mumble", "teamspeak", "ventrilo", "ringcentral", "bluejeans", "linphone", "zoiper", "jami", "threema", "whereby", "gather", "phone link",
    "signal", "element", "tuple", "google meet", "microsoft teams", "zoom workplace",
];
/// Words that would name other things too: only as the whole name.
const ONLY_WHOLE: &[&str] = &["signal", "element", "tuple", "gather"];

fn plain(text: &str) -> String {
    let spaced: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether a program is one for calls and meetings.
fn for_calls(program: &str) -> bool {
    let program = plain(program.trim().trim_end_matches(".exe"));
    let within = |name: &str| format!(" {program} ").contains(&format!(" {name} "));
    CALLS.iter().any(|c| program == *c || !ONLY_WHOLE.contains(c) && within(c))
}

/// Whether a window or a page is one: "Meet – abc-defg-hij".
fn shows_a_call(title: &str) -> bool {
    // Google's: "Meet – abc-defg-hij", and not every film with that word.
    let google = title.trim_start().strip_prefix("Meet").is_some_and(|rest| rest.trim_start().starts_with(['-', '–', '—']));
    let title = plain(title);
    let within = |name: &str| format!(" {title} ").contains(&format!(" {name} "));
    google || ["google meet", "zoom meeting", "microsoft teams", "jitsi meet", "webex", "whereby", "skype", "discord", "whatsapp", "facetime", "messenger"].iter().any(|c| within(c))
}

/// Pages people meet on.
fn is_a_call(address: &str) -> bool {
    let rest = address.split_once("://").map_or(address, |(_, r)| r);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.split(':').next().unwrap_or(host).to_lowercase();
    let of = |site: &str| host == site || host.ends_with(&format!(".{site}"));
    ["meet.google.com", "zoom.us", "zoom.com", "teams.microsoft.com", "teams.live.com", "webex.com", "whereby.com", "meet.jit.si", "discord.com", "web.whatsapp.com", "messenger.com", "web.skype.com", "slack.com", "web.telegram.org", "facetime.apple.com"].iter().any(|s| of(s)) || path.starts_with("meet/")
}

/// What a call means. An error: nothing that could be heard.
fn what(session: &str, input: &Value, desktop: &Desktop) -> Result<What, String> {
    let said = input.get(PROGRAM).and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty());
    let starts = goes_on(input);
    let named_window = input.get("window").is_some_and(|w| !w.is_null());
    let wanted = said.map(str::to_string).or_else(|| desktop.program.clone());
    let wanted = match wanted {
        Some(w) => w,
        None if named_window => return Err("There is no such window. Say program with the program's name, or leave both out to hear everything".into()),
        None => match on(session, None).filter(|(_, l, _)| l.is_on() || !starts) {
            Some((name, listening, people)) => return Ok(What { target: listening.target().clone(), name, people, own: false, going: true }),
            None => ALL.into(),
        },
    };
    let known = plain(&wanted);
    let already = |name: &str| on(session, Some(name)).filter(|(_, l, _)| l.is_on() || !starts);
    if ["browser", "own browser", "meccha", "meccha s browser", "page", "tab"].contains(&known.as_str()) {
        if let Some((_, listening, people)) = already(OWN) {
            return Ok(What { target: listening.target().clone(), name: OWN.into(), people, own: true, going: true });
        }
        let Some((browser, address, _)) = super::browser::at_hand(session) else {
            return Err("Meccha's own browser has no page open. Open it with Browser first; for the person's browser say its name as program, e.g. \"Chrome\"".into());
        };
        let people = is_a_call(&address);
        return Ok(What { target: Target::Own { name: OWN.into(), pid: browser.pid() }, name: OWN.into(), people, own: true, going: false });
    }
    let everything = known == plain(ALL) || ["everything", "all", "computer", "system", "desktop", "speakers"].contains(&known.as_str());
    let name = if everything { ALL.to_string() } else { wanted };
    let found = |name: &str| already(name).map(|(name, l, people)| What { target: l.target().clone(), name, people, own: false, going: true });
    if let Some(one) = found(&name) {
        return Ok(one);
    }
    // By the name the system has for it, so that the person reads who it
    // really is, and one program is not asked about under two names.
    let running = meccha_ears::running();
    // Who plays is not known then: an open program for calls may.
    let silent = running.is_err();
    let running = running.unwrap_or_default();
    let of = |program: &str| meccha_ears::who::means(&name, &[program]);
    if everything {
        let people = silent && desktop.windows.iter().any(|(program, _)| for_calls(program)) || running.iter().any(|r| r.playing && for_calls(&r.name)) || desktop.windows.iter().any(|(_, title)| shows_a_call(title));
        return Ok(What { target: Target::Everything, name, people, own: false, going: false });
    }
    let real = running.iter().map(|r| &r.name).chain(desktop.windows.iter().map(|(p, _)| p)).find(|p| of(p)).cloned().unwrap_or(name.clone());
    if let Some(one) = found(&real) {
        return Ok(one);
    }
    let people = for_calls(&name) || for_calls(&real) || desktop.windows.iter().any(|(p, title)| (*p == real || of(p)) && shows_a_call(title));
    Ok(What { target: Target::Program { name: real.clone(), pid: None }, name: real, people, own: false, going: false })
}

/// Calls that were put before the permission engine: session, call, whom.
static ASKED: Mutex<VecDeque<(String, String, String)>> = Mutex::new(VecDeque::new());

fn asked() -> MutexGuard<'static, VecDeque<(String, String, String)>> {
    ASKED.lock().unwrap_or_else(|p| p.into_inner())
}

/// `input` as the permission engine and the approval box take it: whom it
/// hears, and whether that has to be asked. Whatever a caller wrote there
/// itself is dropped.
pub fn placed(session: &str, input: &Value, desktop: &Desktop) -> Value {
    let mut out = input.clone();
    let Some(o) = out.as_object_mut() else { return out };
    o.shift_remove(FREE);
    o.shift_remove(PEOPLE);
    o.shift_remove(PROGRAM);
    match what(session, input, desktop) {
        Ok(it) => {
            o.insert(PROGRAM.into(), json!(format!("{SOUND_OF}{}", it.name)));
            if it.going || it.own && !it.people || ends(input) {
                o.insert(FREE.into(), json!(true));
            } else if it.people {
                o.insert(PEOPLE.into(), json!(true));
            }
            let mut asked = asked();
            let call = input.to_string();
            asked.retain(|(s, c, _)| s != session || *c != call);
            asked.push_back((session.into(), call, it.name));
            if asked.len() > 200 {
                asked.pop_front();
            }
        }
        // Nothing will be heard: the answer says why, nobody is asked.
        Err(_) => {
            o.insert(FREE.into(), json!(true));
        }
    }
    out
}

fn ends(input: &Value) -> bool {
    input.get("on") == Some(&json!(false))
}

/// Whether the person need not be asked: it is heard already, or a page of
/// Meccha's own browser. Only for what [`placed`] gave; [`run`] looks again.
pub fn is_free(placed: &Value) -> bool {
    placed.get(FREE) == Some(&json!(true))
}

/// In calls and meetings others are heard, who were not asked: the person
/// is, each time. No grant for the session holds for them.
pub fn asks_each_time(placed: &Value) -> bool {
    placed.get(PEOPLE) == Some(&json!(true))
}

fn whom(placed: &Value) -> &str {
    let name = placed.get(PROGRAM).and_then(Value::as_str).unwrap_or(ALL);
    name.strip_prefix(SOUND_OF).unwrap_or(name)
}

/// The question to the person: what will be heard, and what is worth knowing.
pub fn question(placed: &Value) -> (String, String) {
    let words = if placed.get("words") == Some(&json!(false)) { "" } else { ", speech as text" };
    let mut more = if asks_each_time(placed) {
        "other people in the call are heard too, and they do not know it".to_string()
    } else {
        format!("only what is played{words}; never your microphone")
    };
    if goes_on(placed) {
        more += "; until the work or you end it";
    }
    if let Some(path) = placed.get("keep").and_then(Value::as_str) {
        more += &format!("; saved to {path}");
    }
    (format!("Listen to {}", whom(placed)), more)
}

/// A grant for the session, after "Yes, and don't ask again for".
pub fn grant(program: &str) -> Option<String> {
    program.strip_prefix(SOUND_OF).map(|p| format!("listening to {p}"))
}

/// A call in one line.
pub fn label(input: &Value) -> String {
    let name = input.get(PROGRAM).or_else(|| input.get("window")).and_then(Value::as_str).map(|n| n.strip_prefix(SOUND_OF).unwrap_or(n));
    let to = name.map(|n| format!(" to {n}")).unwrap_or_default();
    if ends(input) {
        return format!("Stop listening{to}");
    }
    let until: Vec<String> = kinds(input.get("until")).iter().map(Kind::comes).collect();
    if until.is_empty() { format!("Listen{to}") } else { format!("Listen{to} until {}", until.join(" or ")) }
}

// ── What is waited for ──────────────────────────────────────────────────

/// What a call can wait for, and what the agent can be told of.
#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Quiet,
    Sound,
    Starts,
    Stops,
    Beep,
    Louder,
    Quieter,
    Left,
    Right,
    Again,
    /// Anything that is said, and these words.
    Words,
    Said(String),
}

/// What is waited for: one or several of the names, or words that are said.
/// In quotation marks the names are words too.
fn kinds(asked: Option<&Value>) -> Vec<Kind> {
    let text = match asked {
        Some(Value::Array(all)) => return all.iter().flat_map(|one| kinds(Some(one))).collect(),
        Some(Value::String(text)) => text.trim(),
        _ => return Vec::new(),
    };
    if text.is_empty() {
        return Vec::new();
    }
    let bare = text.trim_matches(['"', '“', '”']);
    if bare.len() < text.len() {
        return vec![Kind::Said(bare.to_string())];
    }
    let names: Vec<&str> = text.split([',', '|']).flat_map(|p| p.split(" or ")).flat_map(|p| p.split(" and ")).map(str::trim).filter(|p| !p.is_empty()).collect();
    names.iter().map(|name| Kind::named(name)).collect::<Option<Vec<_>>>().unwrap_or_else(|| vec![Kind::Said(text.to_string())])
}

impl Kind {
    fn named(name: &str) -> Option<Kind> {
        Some(match plain(name).trim_start_matches("a ") {
            "quiet" | "silence" | "silent" => Kind::Quiet,
            "sound" | "sounds" | "anything" => Kind::Sound,
            "start" | "starts" => Kind::Starts,
            "stop" | "stops" => Kind::Stops,
            "beep" | "beeps" | "tone" | "tones" => Kind::Beep,
            "louder" => Kind::Louder,
            "quieter" => Kind::Quieter,
            "left" => Kind::Left,
            "right" => Kind::Right,
            "again" | "the same" | "same" => Kind::Again,
            "words" | "speech" => Kind::Words,
            _ => return None,
        })
    }

    /// "until …"
    fn comes(&self) -> String {
        match self {
            Kind::Quiet => "it is quiet".into(),
            Kind::Sound => "something is heard".into(),
            Kind::Starts => "a sound starts".into(),
            Kind::Stops => "a sound stops".into(),
            Kind::Beep => "a tone is heard".into(),
            Kind::Louder => "it gets louder".into(),
            Kind::Quieter => "it gets quieter".into(),
            Kind::Left => "a sound is on the left".into(),
            Kind::Right => "a sound is on the right".into(),
            Kind::Again => "a sound comes again".into(),
            Kind::Words => "something is said".into(),
            Kind::Said(words) => format!("\"{words}\" is said"),
        }
    }

    fn needs_words(&self) -> bool {
        matches!(self, Kind::Words | Kind::Said(_))
    }

    fn is(&self, what: &Happened) -> bool {
        match (self, what) {
            (Kind::Sound, _) => true,
            (Kind::Starts, Happened::Starts { .. }) | (Kind::Stops, Happened::Stops { .. }) | (Kind::Beep, Happened::Tone { .. }) => true,
            (Kind::Louder, Happened::Louder { .. }) | (Kind::Quieter, Happened::Quieter { .. }) | (Kind::Again, Happened::Again { .. }) => true,
            (Kind::Left, Happened::Starts { side, .. } | Happened::Moves { to: side }) => *side == Side::Left,
            (Kind::Right, Happened::Starts { side, .. } | Happened::Moves { to: side }) => *side == Side::Right,
            _ => false,
        }
    }
}

/// So long without a sound is quiet, by whether the program still has it open.
fn is_quiet(quiet: Option<f64>, open: Option<bool>) -> bool {
    quiet.is_some_and(|q| q >= if open == Some(false) { QUIET.0 } else { QUIET.1 })
}

// ── Told at once ────────────────────────────────────────────────────────

/// Under which name news of a listening comes.
fn source(name: &str) -> String {
    format!("listening to {name}")
}

/// What is heard reaches an order the agent has given its hands, at once.
fn to_hands(session: &str, step: &Step) {
    for m in step.moments {
        let ago = Duration::from_secs_f64((step.at - m.at).clamp(0.0, 60.0));
        meccha_desk::hands::heard(session, &m.what, step.taken.checked_sub(ago).unwrap_or(step.taken));
    }
}

/// Only an order may ask for what is heard, and only while something is.
fn for_hands(session: &str) {
    let hears = going().iter().filter_map(|a| a.get(session)).flatten().any(|g| g.listening.is_on() && !g.listening.waits());
    meccha_desk::hands::listens(session, hears);
}

fn only_hands(session: &str, ears: &Listening) {
    let session = session.to_string();
    ears.follow(Some(Arc::new(move |step: &Step| to_hands(&session, step))));
}

/// Puts what the agent wants to be told of into its inbox.
struct Teller {
    session: String,
    name: String,
    kinds: Vec<Kind>,
    /// How long the turn stays open when nothing comes.
    patience: Duration,
    ears: Weak<Listening>,
    state: Arc<AppState>,
    cwd: PathBuf,
    session_dir: PathBuf,
    call: Value,
    telling: Mutex<Telling>,
}

struct Telling {
    /// What happened and was not read yet.
    waits: Vec<String>,
    /// The words that were read before they were final.
    draft: String,
    /// It is quiet, and that was told.
    quiet: bool,
    /// How often the words that are waited for were there.
    said: HashMap<String, usize>,
    /// When a sound was told to have stopped.
    stopped: Option<f64>,
    /// How late words come, as that was last told.
    late: f64,
    /// It was told that the speech model still loads.
    loads: bool,
    /// When the agent last heard of anything.
    since: Instant,
    open: bool,
}

impl Teller {
    fn lock(&self) -> MutexGuard<'_, Telling> {
        self.telling.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn begin(ctx: &ToolContext, name: &str, ears: &Arc<Listening>, kinds: Vec<Kind>, patience: f64, call: &Value) -> Arc<Teller> {
        let telling = Telling { waits: Vec::new(), draft: String::new(), quiet: false, said: HashMap::new(), stopped: None, late: 0.0, loads: false, since: Instant::now(), open: true };
        let teller = Arc::new(Teller {
            session: ctx.session_id.clone(),
            name: name.into(),
            patience: Duration::from_secs_f64(patience),
            ears: Arc::downgrade(ears),
            state: ctx.state.clone(),
            cwd: ctx.cwd.clone(),
            session_dir: ctx.session_dir.clone(),
            call: call.clone(),
            kinds,
            telling: Mutex::new(telling),
        });
        ears.read_along(teller.kinds.iter().any(Kind::needs_words));
        let (reader, follower) = (teller.clone(), teller.clone());
        let body: registry::Body = Arc::new(move || reader.read());
        ears.follow(Some(Arc::new(move |step: &Step| {
            to_hands(&follower.session, step);
            if let Some(now) = follower.hears(step) {
                registry::post_live(&follower.session, &source(&follower.name), now, &body);
            }
        })));
        teller
    }

    /// Notes what is new. `Some`: the agent is told, `true`: at once.
    fn hears(&self, step: &Step) -> Option<bool> {
        let mut t = self.lock();
        let before = t.waits.len();
        for moment in step.moments.iter().filter(|m| self.kinds.iter().any(|k| k.is(&m.what))) {
            t.waits.push(say::moment(moment));
            match moment.what {
                Happened::Stops { .. } => t.stopped = Some(moment.at),
                Happened::Starts { .. } => t.stopped = None,
                _ => {}
            }
        }
        if let Some(why) = step.doubt {
            // Known only some time after: what was told is taken back.
            if let Some(at) = t.stopped.take().filter(|at| step.at - at < 15.0) {
                t.waits.push(format!("[{}] CORRECTION: whether it stopped then is not known. {why}", say::fine(at)));
            }
        }
        if self.kinds.contains(&Kind::Quiet) && step.doubt.is_none() && !t.quiet && is_quiet(step.quiet, step.open) {
            t.quiet = true;
            t.waits.push(format!("[{}] it is quiet since {}", say::fine(step.at), say::fine(step.at - step.quiet.unwrap_or(0.0))));
        }
        if step.quiet.is_some_and(|q| q < 0.5) {
            t.quiet = false;
        }
        if step.words {
            for words in self.kinds.iter().filter_map(|k| if let Kind::Said(words) = k { Some(words) } else { None }) {
                let times = self.ears.upgrade().map_or(0, |ears| ears.times_said(words));
                let known = t.said.insert(words.clone(), times).unwrap_or(0);
                if times > known {
                    t.waits.push(format!("[{}] \"{words}\" was said", say::fine(step.at)));
                }
            }
        }
        // Once: or the agent takes a silent recogniser for silence.
        if !t.loads && self.kinds.iter().any(Kind::needs_words) {
            if let Some(seconds) = self.ears.upgrade().and_then(|ears| ears.loading()).filter(|s| *s >= say::LATE) {
                t.loads = true;
                t.waits.push(format!("({})", say::loading(seconds)));
            }
        }
        if let Some(why) = step.ended {
            t.open = false;
            if !why.is_empty() {
                t.waits.push(format!("[{}] listening ended: {}.", say::fine(step.at), why.trim_end_matches('.')));
            }
        } else if t.open && t.waits.len() == before && t.since.elapsed() > self.patience {
            t.open = false;
            let kinds: Vec<String> = self.kinds.iter().map(Kind::comes).collect();
            t.waits.push(format!("[{}] for {} nothing came of what you wait for ({}). Listening goes on, but your turn stays open for it no longer: listen with tell to wait on, or with on:false to end it.", say::fine(step.at), say::length(self.patience.as_secs_f64()), kinds.join(", ")));
        }
        let now = t.waits.len() > before;
        let reads = step.words && self.kinds.contains(&Kind::Words);
        if now || reads {
            t.since = Instant::now();
        }
        (now || reads).then_some(now)
    }

    /// What the agent has not read yet.
    fn read(&self) -> String {
        let words = match self.ears.upgrade().filter(|_| self.kinds.contains(&Kind::Words)) {
            Some(ears) => ears.words(),
            None => Default::default(),
        };
        let mut t = self.lock();
        t.since = Instant::now();
        let mut out = std::mem::take(&mut t.waits);
        out.extend(words.lines.iter().map(say::line));
        if !words.lines.is_empty() {
            let last = letters(&words.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" "));
            let first = letters(&t.draft);
            // The rest of what was read comes later, or this is more of it.
            if !last.starts_with(&first) && !first.starts_with(&last) {
                out.push(format!("(So it is final. Before that you read: \"{}\")", t.draft));
            }
            t.draft.clear();
        }
        if !words.unfinished.is_empty() && words.unfinished != t.draft {
            out.push(format!("[{}, not final] {}", say::clock(words.since), more(&t.draft, &words.unfinished)));
            t.draft = words.unfinished;
        }
        // Once, and again when it has become much worse.
        let late = self.ears.upgrade().filter(|_| !out.is_empty() && self.kinds.iter().any(Kind::needs_words)).and_then(|e| e.late());
        if let Some(late) = late.filter(|l| *l >= say::LATE && *l > 1.5 * t.late) {
            t.late = late;
            out.push(format!("({})", say::late(late)));
        }
        drop(t);
        if out.is_empty() {
            return String::new();
        }
        let text = out.join("\n");
        note_provenance(&self.state, &self.cwd, &self.call, &text);
        crate::compaction::kept_whole(&self.session_dir, "listen", &text, SHOWN)
    }

    /// The agent has read all of it in the answer to a call.
    fn was_read(&self) {
        let mut t = self.lock();
        t.waits.clear();
        t.draft.clear();
        // What is being said still holds words that were read.
        let ears = self.ears.upgrade();
        t.said.iter_mut().for_each(|(words, times)| *times = ears.as_ref().map_or(0, |e| e.times_said(words)));
        t.since = Instant::now();
        drop(t);
        registry::drop_live(&self.session, &source(&self.name));
    }
}

/// What `now` has more than `before`, or all of it where that has changed.
fn more(before: &str, now: &str) -> String {
    let (old, new) = (letters(before), letters(now));
    if old.is_empty() || !format!("{new} ").starts_with(&format!("{old} ")) {
        return now.to_string();
    }
    // The words of `now` as it stands after those that were there already.
    let known = old.split(' ').count();
    let mut words = 0;
    for part in now.split_inclusive(' ') {
        if words >= known {
            let at = part.as_ptr() as usize - now.as_ptr() as usize;
            return format!("… {}", &now[at..]);
        }
        words += letters(part).split_whitespace().count();
    }
    now.to_string()
}

// ── The call ────────────────────────────────────────────────────────────

fn number(input: &Value, key: &str) -> Option<f64> {
    input.get(key).and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())).filter(|n| n.is_finite()).map(|n| n.max(0.0))
}

/// How a wait ended.
#[derive(PartialEq)]
enum End {
    /// What was waited for came.
    Came,
    Time,
    /// Nothing at all was heard, so there was no end of it either.
    NeverBegan,
    /// Nothing comes, and that may not be silence.
    Unsure,
    /// No words can be heard here.
    Mute,
    Stopped,
}

/// Blocks until one of what is waited for has come; without any of it for
/// some time.
fn wait(ears: &Listening, until: &[Kind], seconds: Option<f64>, stop: &AtomicBool) -> End {
    let began = Instant::now();
    let only_quiet = until == [Kind::Quiet];
    let limit = match until {
        [] => Some(seconds.unwrap_or(SECONDS)),
        _ if only_quiet => seconds,
        _ => Some(seconds.unwrap_or(PATIENCE)),
    };
    ears.eager(until.iter().any(Kind::needs_words));
    let came = |kind: &Kind| match kind {
        Kind::Quiet => !ears.in_doubt() && is_quiet(ears.quiet_for(), ears.open()),
        // Also what came just before the question.
        Kind::Sound => ears.anything_new(),
        Kind::Words => ears.spoken(),
        Kind::Said(words) => ears.said(words),
        kind => ears.happened(|what| kind.is(what)),
    };
    let end = loop {
        if stop.load(Ordering::Relaxed) {
            break End::Stopped;
        }
        if until.iter().any(came) {
            break End::Came;
        }
        if !until.is_empty() && until.iter().all(Kind::needs_words) && !ears.writes() {
            break End::Mute;
        }
        let passed = began.elapsed().as_secs_f64();
        if only_quiet && ears.in_doubt() && passed >= UNSURE && ears.quiet_for().is_none_or(|q| q >= UNSURE) {
            break End::Unsure;
        }
        if only_quiet && seconds.is_none() && ears.last_heard().is_none() && passed >= PATIENCE {
            break End::NeverBegan;
        }
        if limit.is_some_and(|l| passed >= l) || !ears.is_on() {
            break End::Time;
        }
        // Wakes with each piece of sound and each word.
        ears.stir(Duration::from_millis(15));
    };
    ears.eager(false);
    end
}

/// The system has not opened the sound: why that may be, and what helps.
fn not_yet(name: &str, stays: bool) -> String {
    let why = if cfg!(target_os = "macos") {
        format!("macOS does not let Meccha hear {name} yet. The first time, macOS asks the person whether Meccha may record the system's sound, and waits for the answer: tell them to look for that question on their screen.")
    } else {
        format!("The sound system of this computer has not answered yet, so {name} is not heard.")
    };
    let then = if stays {
        "Listening begins by itself once it is allowed, and you are told then. Go on with what needs no sound; on:false ends the waiting."
    } else {
        "Nothing was heard. Make the call again after that; with on:true it begins by itself."
    };
    format!("{why} {then}")
}

/// Tells the agent how the waiting for the system ended.
fn tell_when_open(session: &str, name: &str, ears: &Listening) {
    let (session, name) = (session.to_string(), name.to_string());
    ears.then(Box::new(move |how| {
        for_hands(&session);
        // Who is told of what is heard is told of the end as well.
        let told = going().as_ref().and_then(|all| all.get(&session)).is_some_and(|mine| mine.iter().any(|g| g.name == name && g.teller.is_some()));
        let text = match how {
            Err(_) if told => return registry::bump(),
            Ok(()) => format!("Listening to {name} has begun: the system opened the sound. What was played before that was not heard."),
            Err(why) => format!("Listening to {name} could not begin: {why}"),
        };
        registry::post_notice(&session, format!("<monitor-event id=\"{}\">\n{text}\n</monitor-event>", source(&name).replace('"', "'")));
    }));
}

/// Ends the waiting when nobody waits for it any more.
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Runs `work` where it may block, and meanwhile says how far it is.
async fn beside<T: Send + 'static>(name: &str, ears: &Arc<Listening>, work: impl FnOnce(&Listening, &AtomicBool) -> T + Send + 'static) -> Result<T, String> {
    let stop = Stop(Arc::default());
    let (flag, heard) = (stop.0.clone(), ears.clone());
    let mut done = tokio::task::spawn_blocking(move || work(&heard, &flag));
    loop {
        tokio::select! {
            out = &mut done => return out.map_err(|e| e.to_string()),
            _ = tokio::time::sleep(Duration::from_millis(300)) => so_far::says(|| {
                let loads = ears.loading().filter(|s| *s >= 1.0).map(|_| " · the speech model is still loading".to_string());
                let latest = ears.latest().map(|l| format!(" · {}", tail(&l, 90))).or(loads).unwrap_or_default();
                format!("Listening to {name} · {}{latest}", say::clock(ears.seconds()))
            }),
        }
    }
}

/// The end of a text.
fn tail(text: &str, most: usize) -> String {
    let n = text.chars().count();
    if n <= most { text.to_string() } else { format!("…{}", text.chars().skip(n - most).collect::<String>()) }
}

/// Whether a file may be made here; asks the person where that is needed.
/// Gives what they said with their yes.
pub(crate) async fn may_keep(ctx: &ToolContext, path: &std::path::Path, what: &str) -> Result<Option<String>, String> {
    let path = path.display().to_string();
    may(ctx, "Write", &json!({"file_path": path, "content": format!("({what})")}), &path).await
}

/// Whether all that this computer plays may be heard for a film, which is
/// the same question as for listening to it, with the same answer.
pub(crate) async fn may_hear(ctx: &ToolContext, film: &std::path::Path) -> Result<Option<String>, String> {
    let (session, asked) = (ctx.session_id.clone(), json!({"action": "listen", "program": "everything", "on": true, "words": false, "keep": film.display().to_string()}));
    let placed = tokio::task::spawn_blocking(move || super::computer::placed(&session, &asked)).await.map_err(|e| e.to_string())?;
    may(ctx, TOOL, &placed, ALL).await
}

/// Whether `input` may be done, `shown` in a few words.
async fn may(ctx: &ToolContext, tool: &str, input: &Value, shown: &str) -> Result<Option<String>, String> {
    use crate::ui::PermissionChoice;
    match ctx.permissions.check(tool, input) {
        Decision::Allow => Ok(None),
        Decision::Deny(why) => Err(crate::ui::rule_denial_message(&why)),
        Decision::Ask(why) if ctx.permissions.full_autonomy() => Err(ctx.state.account.not_done(tool, shown, &why)),
        Decision::Ask(why) if !ctx.interactive => Err(crate::ui::unattended_denial_message(tool, &why, "")),
        Decision::Ask(why) => {
            let tell = |on| {
                if let Some(tx) = &ctx.event_tx {
                    let _ = tx.send(crate::agent::AgentEvent::PromptActive(on));
                }
            };
            crate::dictate::wait_until_finished();
            tell(true);
            let helper = (ctx.depth > 0).then(|| {
                let helpers = ctx.state.subagents.lock().unwrap_or_else(|p| p.into_inner());
                helpers.iter().find(|a| a.id == ctx.session_id).map(|a| a.agent_type.clone()).unwrap_or_default()
            });
            let asker = crate::ui::Asker { call: &ctx.call, helper: helper.as_deref().map(|kind| (kind, ctx.session_id.as_str())) };
            let runs = ctx.permissions.runs_if_free(tool, input);
            let choice = ctx.prompter.permission(crate::ui::PermissionAsk { asker, tool, input, reason: &why, while_there: false, judge: Some((ctx.permissions.as_ref(), runs)) }).await;
            tell(false);
            match choice {
                PermissionChoice::Allow => Ok(None),
                PermissionChoice::AllowAlways => {
                    ctx.permissions.remember_session(tool, input);
                    Ok(None)
                }
                PermissionChoice::AllowWithNote { note, always } => {
                    if always {
                        ctx.permissions.remember_session(tool, input);
                    }
                    Ok(Some(note))
                }
                PermissionChoice::Freed => Box::pin(may(ctx, tool, input, shown)).await,
                PermissionChoice::DenyWithFeedback(why) => Err(crate::ui::denial_message(tool, Some(&why))),
                PermissionChoice::Interrupt => Err(crate::ui::interrupted_denial_message(tool)),
                PermissionChoice::Deny | PermissionChoice::Away => Err(crate::ui::denial_message(tool, None)),
            }
        }
    }
}

pub(super) fn scratch(ctx: &ToolContext) -> PathBuf {
    crate::permissions::scratch_dir().unwrap_or(&ctx.session_dir).join("sound")
}

/// Hears what a call names. `desktop` as [`placed`] had it.
pub async fn run(ctx: &ToolContext, input: &Value, desktop: Desktop) -> ToolOutcome {
    match run_or(ctx, input, desktop).await {
        Ok(out) => out,
        Err(e) => ToolOutcome::err(e),
    }
}

async fn run_or(ctx: &ToolContext, input: &Value, desktop: Desktop) -> Result<ToolOutcome, String> {
    let session = ctx.session_id.clone();
    let it = {
        let (session, input) = (session.clone(), input.clone());
        tokio::task::spawn_blocking(move || what(&session, &input, &desktop)).await.map_err(|e| e.to_string())??
    };
    if ends(input) {
        return finish(ctx, input, &it.name).await;
    }
    let call = input.to_string();
    let was_asked = {
        let mut asked = asked();
        let at = asked.iter().position(|(s, c, name)| *s == session && *c == call && *name == it.name);
        at.and_then(|at| asked.remove(at)).is_some()
    };
    let placed = json!({"action": "listen", PROGRAM: format!("{SOUND_OF}{}", it.name), PEOPLE: it.people});
    if !it.going {
        match ctx.permissions.check(TOOL, &placed) {
            Decision::Deny(why) => return Err(crate::ui::rule_denial_message(&why)),
            Decision::Allow => {}
            Decision::Ask(_) if was_asked || it.own && !it.people => {}
            Decision::Ask(_) => return Err(format!("This would listen to {}, which the person was not asked about. Make the call again: then they are asked", it.name)),
        }
    }
    let (until, tell) = (kinds(input.get("until")), kinds(input.get("tell")));
    let stays = goes_on(input);
    let wants_words = input.get("words") != Some(&json!(false)) || until.iter().chain(&tell).any(Kind::needs_words);
    let page = if it.own { page(&session).await } else { String::new() };
    let (mut kept, mut note) = (None, None);
    let ears = if it.going {
        on(&session, Some(&it.name)).map(|(_, l, _)| l).ok_or("The listening has just ended. Make the call again")?
    } else {
        if let Some(path) = input.get("keep").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()) {
            let path = crate::config::resolve_user_path(path, &ctx.cwd);
            let path = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) { path } else { path.with_extension("wav") };
            note = may_keep(ctx, &path, &format!("the sound of {}, as it is heard", it.name)).await?;
            kept = Some(path);
        }
        let options = Options { words: wants_words, keep: kept.clone(), scratch: scratch(ctx) };
        let target = it.target.clone();
        let starts = tokio::task::spawn_blocking(move || Listening::start(target, options, Box::new(|| crate::dictate::engine().scribe(None))));
        let ears = Arc::new(starts.await.map_err(|e| e.to_string())??);
        if stays {
            let mut all = going();
            let mine = all.get_or_insert_with(HashMap::new).entry(session.clone()).or_default();
            mine.retain(|g| g.name != it.name);
            mine.push(Going { name: it.name.clone(), listening: ears.clone(), people: it.people, helper: ctx.depth > 0, teller: None });
            drop(all);
            only_hands(&session, &ears);
            tell_when_open(&session, &it.name, &ears);
        }
        ears
    };
    if ears.waits() && !stays && !it.going {
        ears.end();
        return Err(not_yet(&it.name, false));
    }
    for_hands(&session);
    let mut told = String::new();
    let mute = !tell.is_empty() && tell.iter().all(Kind::needs_words) && !ears.writes();
    if !tell.is_empty() && !mute {
        let patience = number(input, "seconds").filter(|s| *s > 0.0).unwrap_or(OPEN);
        let comes: Vec<String> = tell.iter().map(Kind::comes).collect();
        told = format!("\nThe moment {} you are told in a <monitor-event>, also in the middle of a thought; your turn stays open for it, up to {} without any.", comes.join(" or "), say::length(patience));
        let teller = Teller::begin(ctx, &it.name, &ears, tell.clone(), patience, input);
        if let Some(one) = going().as_mut().and_then(|all| all.get_mut(&session)).and_then(|mine| mine.iter_mut().find(|g| g.name == it.name)) {
            one.teller = Some(teller);
        }
    } else if input.get("tell").is_some() {
        // Of nothing more, or of words where none are written.
        if mute {
            told = "\nYou cannot be told what is said: no words are written down here.".into();
        }
        only_hands(&session, &ears);
        ears.read_along(false);
        if let Some(one) = going().as_mut().and_then(|all| all.get_mut(&session)).and_then(|mine| mine.iter_mut().find(|g| g.name == it.name)) {
            one.teller = None;
        }
        registry::drop_live(&session, &source(&it.name));
    }
    let mut saved = kept.map(|p| format!("\n\nThe sound is saved to {}.", p.display())).unwrap_or_default();
    if let Some(note) = note {
        saved += &format!("\n{} {note}", crate::ui::USER_APPROVED_NOTE_PREFIX);
    }
    if ears.waits() {
        return Ok(ToolOutcome::ok(format!("{}{told}{page}{saved}", not_yet(&it.name, true))));
    }
    // Begun, and nothing to wait for: the next act can make the sound.
    if stays && until.is_empty() && (number(input, "seconds").is_none() || !tell.is_empty()) {
        let from = if it.going { "Still listening" } else { "Listening" };
        let mut out = format!("{from} to {} beside everything else. Go on with the next action; listen again gives what was heard since, on:false ends it.{told}", it.name);
        if ears.open() == Some(false) {
            out += &format!("\n{} uses no sound yet: now is the time to start what plays.", it.name);
        }
        if wants_words {
            if let meccha_voice::Readiness::NeedsModel(_) = crate::dictate::engine().readiness() {
                out += &format!("\n{}", say::no_words(&crate::dictate::engine().readiness()));
            }
        }
        return Ok(ToolOutcome::ok(format!("{out}{page}{saved}")));
    }
    let lasts = stays || it.going;
    {
        let (ears, name) = (ears.clone(), it.name.clone());
        so_far::hands_back(move || {
            let heard = ears.heard(Duration::from_millis(300), &AtomicBool::new(false));
            so_far::Cut { text: say::told(&heard, &name), picture: None }
        });
    }
    // One that goes on and is only asked for what it has is answered at once.
    let at_once = it.going && until.is_empty() && number(input, "seconds").is_none();
    let seconds = number(input, "seconds");
    let (waited, quiet) = (until.iter().map(Kind::comes).collect::<Vec<_>>().join(" or "), until == [Kind::Quiet]);
    let (end, heard) = beside(&it.name, &ears, move |ears, stop| {
        let end = if at_once { End::Came } else { wait(ears, &until, seconds, stop) };
        if !lasts {
            ears.end();
        }
        // Something happened that has to be told now; the words come later.
        let hurry = lasts && end == End::Came && !until.is_empty() && !until.iter().any(|k| k.needs_words() || *k == Kind::Quiet);
        // What a call that was stopped has heard is handed back by itself.
        if end == End::Stopped {
            return None;
        }
        // The first time the model has to be loaded; after that words come
        // faster than they are said.
        Some((end, ears.heard(Duration::from_secs_f64(if hurry { 0.0 } else { 60.0 + ears.seconds() }), stop)))
    })
    .await?
    .ok_or("Stopped.")?;
    let mut text = String::new();
    let mut failed = false;
    match end {
        End::Came | End::Stopped => {}
        End::Mute => {
            failed = true;
            text += &format!("It cannot be told whether {waited}: no words are written down here.\n");
        }
        End::Unsure => text += "It cannot be told from here whether it is quiet.\n",
        End::NeverBegan => text += &format!("Nothing began to play within {}, so there was no end to wait for.\n", say::length(PATIENCE)),
        End::Time if quiet => text += "It did not get quiet.\n",
        End::Time if waited.is_empty() => {}
        End::Time => {
            failed = true;
            text += &format!("Not once within {}: {waited}. Here is what was heard; seconds waits longer.\n", say::length(heard.to - heard.from));
        }
    }
    text += &say::told(&heard, &it.name);
    text += &page;
    text += &saved;
    if lasts && heard.ended.is_none() {
        text += "\n\nListening goes on; on:false ends it.";
        let teller = going().as_ref().and_then(|all| all.get(&session)).and_then(|mine| mine.iter().find(|g| g.name == it.name)).and_then(|g| g.teller.clone());
        teller.iter().for_each(|t| t.was_read());
        text += &told;
    } else if lasts {
        forget(&session, &it.name);
    }
    note_provenance(&ctx.state, &ctx.cwd, input, &text);
    let mut out = ToolOutcome { output: text, is_error: failed, image: None };
    // Where nobody speaks a picture says more than the measures: a tune, an
    // effect, a fault in the sound.
    let spoken = !heard.lines.is_empty() || !heard.unfinished.is_empty();
    if let Some(sounds) = heard.sounds.as_ref().filter(|_| !spoken && !heard.silence() && ctx.runtime.provider.images_allowed()) {
        if let Ok(Some(png)) = sounds.picture(heard.from) {
            out.image = super::paint::attach(png, "sound".into());
            if out.image.is_some() {
                out.output += &format!("\nThe waveform and below it the pitches over time. {}", super::fs_tools::IMAGE_ATTACHED);
            }
        }
    }
    Ok(out)
}

/// `on: false`: what was heard since the last time, and no more.
async fn finish(ctx: &ToolContext, input: &Value, name: &str) -> Result<ToolOutcome, String> {
    let Some((name, ears, _)) = on(&ctx.session_id, Some(name)) else {
        let others = now(&ctx.session_id);
        let others = if others.is_empty() { "Nothing is being listened to".to_string() } else { format!("Listening goes on to: {}", others.join(", ")) };
        return Err(format!("{name} is not being listened to. {others}."));
    };
    ears.follow(None);
    forget(&ctx.session_id, &name);
    for_hands(&ctx.session_id);
    registry::drop_live(&ctx.session_id, &source(&name));
    let heard = beside(&name, &ears, |ears, stop| {
        ears.close();
        ears.heard(Duration::from_secs_f64(60.0 + ears.seconds()), stop)
    })
    .await?;
    let text = format!("{}\n\nListening to {name} has ended.", say::told(&heard, &name));
    note_provenance(&ctx.state, &ctx.cwd, input, &text);
    Ok(ToolOutcome::ok(text))
}

/// What is said in a video is somebody else's words: the session is marked
/// by them as it is by a web page's.
fn note_provenance(state: &AppState, cwd: &Path, input: &Value, text: &str) {
    state.memory.taint();
    let mut o = crate::evidence::observe("", TOOL, input, text, false, cwd, &|_| true);
    o.untrusted = true;
    o.source = "what the computer plays".into();
    o.content = Some(text.chars().take(crate::evidence::WEB_CONTENT_CAP).collect());
    state.observations.lock().unwrap_or_else(|p| p.into_inner()).record(o);
}

// ── Meccha's own browser ────────────────────────────────────────────────

/// What plays on the page, and whether it has subtitles.
const PLAYERS: &str = r#"[...document.querySelectorAll("video,audio")].slice(0, 20).map(m => ({
  paused: m.paused, muted: m.muted || m.volume === 0,
  subtitles: [...m.textTracks].filter(t => ["subtitles", "captions"].includes(t.kind)).map(t => t.label || t.language || t.kind)
}))"#;

async fn page(session: &str) -> String {
    let Some((browser, _, tab)) = super::browser::at_hand(session) else { return String::new() };
    let look = async { browser.page(&tab).await.ok()?.evaluate(PLAYERS).await.ok() };
    let players = tokio::time::timeout(Duration::from_secs(2), look).await.ok().flatten();
    players.map(|p| about_players(&p)).unwrap_or_default()
}

fn about_players(players: &Value) -> String {
    let all = players.as_array().map(Vec::as_slice).unwrap_or_default();
    let is = |p: &Value, key: &str| p[key] == true;
    let mut out = String::new();
    if !all.is_empty() && all.iter().all(|p| is(p, "paused")) {
        out += "\n\nThe page's player is paused: start it, then listen.";
    } else if !all.is_empty() && all.iter().all(|p| is(p, "paused") || is(p, "muted")) {
        out += "\n\nThe page's player is muted: turn its sound on to hear it.";
    }
    let languages: Vec<&str> = all.iter().flat_map(|p| p["subtitles"].as_array().into_iter().flatten()).filter_map(Value::as_str).collect();
    if !languages.is_empty() {
        out += &format!("\n\nThe page has subtitles ({}).", languages.join(", "));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop(windows: &[(&str, &str)]) -> Desktop {
        Desktop { program: None, windows: windows.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect() }
    }

    #[test]
    fn the_person_is_asked_whom_they_would_think_of() {
        let s = "listen-placed";
        let windows = desktop(&[("Notepad Player", "song.wav"), ("Zoom Workplace", "Zoom Meeting"), ("Some Browser", "Meet – abc-defg-hij")]);
        let out = placed(s, &json!({"action": "listen", "program": "notepad", "heard": true, "people": false}), &windows);
        assert_eq!(out["program"], "sound of Notepad Player");
        assert!(!is_free(&out) && !asks_each_time(&out), "what a caller writes there does not count: {out}");
        let (title, more) = question(&out);
        assert_eq!(title, "Listen to Notepad Player");
        assert!(more.contains("never your microphone"), "{more}");
        for call in ["zoom", "Some Browser", "Microsoft Teams"] {
            let out = placed(s, &json!({"action": "listen", "program": call}), &windows);
            assert!(asks_each_time(&out), "{call}");
            assert!(question(&out).1.contains("other people"), "{call}");
        }
        assert!(asks_each_time(&placed(s, &json!({"action": "listen"}), &windows)), "all of it holds a meeting too");
        let all = placed(s, &json!({"action": "listen", "on": true}), &Desktop::default());
        assert_eq!(all["program"], "sound of everything this computer plays");
        assert!(question(&all).1.contains("until the work or you end it"));
        let by_window = Desktop { program: Some("Notepad Player".into()), ..windows };
        assert_eq!(placed(s, &json!({"action": "listen", "window": "w2"}), &by_window)["program"], "sound of Notepad Player");
    }

    #[test]
    fn programs_for_calls_are_known() {
        for yes in ["Zoom", "Microsoft Teams", "Discord.exe", "WhatsApp Desktop", "Signal", "FaceTime"] {
            assert!(for_calls(yes), "{yes}");
        }
        for no in ["Firefox", "Signal Generator", "Spotify", "Element Studio", "Zoomer"] {
            assert!(!for_calls(no), "{no}");
        }
        assert!(is_a_call("https://meet.google.com/abc") && is_a_call("https://us02.zoom.us/j/1") && !is_a_call("https://notzoom.us/") && !is_a_call("https://www.youtube.com/watch?v=meet.google.com"));
    }

    #[test]
    fn calls_are_told_apart_and_read_as_one_line() {
        assert!(is(&json!({"action": "listen"})) && is(&json!({"action": "wait", "until": "quiet"})) && !is(&json!({"action": "wait", "text": "Done"})) && !is(&json!({"action": "click"})));
        assert_eq!(label(&json!({"action": "listen", "program": "sound of Firefox"})), "Listen to Firefox");
        assert_eq!(label(&json!({"action": "wait", "until": "quiet"})), "Listen until it is quiet");
        assert_eq!(label(&json!({"action": "listen", "until": "thank you"})), "Listen until \"thank you\" is said");
        assert_eq!(label(&json!({"action": "listen", "on": false})), "Stop listening");
        assert_eq!(grant("sound of Firefox").as_deref(), Some("listening to Firefox"));
        assert_eq!(grant("Firefox"), None);
    }

    #[test]
    fn subtitles_are_offered_and_a_silent_player_is_said() {
        let players = json!([{"paused": false, "muted": true, "subtitles": ["English", "Deutsch"]}]);
        let said = about_players(&players);
        assert!(said.contains("is muted") && said.contains("subtitles (English, Deutsch)"), "{said}");
        assert!(about_players(&json!([{"paused": true, "muted": false, "subtitles": []}])).contains("is paused"));
        assert_eq!(about_players(&json!([{"paused": false, "muted": false, "subtitles": []}])), "");
        assert_eq!(about_players(&json!([])), "");
    }

    #[test]
    fn what_is_waited_for_has_names_and_all_else_is_words() {
        let of = |v: Value| kinds(Some(&v));
        assert_eq!(of(json!("beep")), [Kind::Beep]);
        assert_eq!(of(json!("Start, stop or louder")), [Kind::Starts, Kind::Stops, Kind::Louder]);
        assert_eq!(of(json!(["words", "a beep"])), [Kind::Words, Kind::Beep]);
        assert_eq!(of(json!("start and stop the engine")), [Kind::Said("start and stop the engine".into())]);
        assert_eq!(of(json!("\"stop\"")), [Kind::Said("stop".into())]);
        assert!(of(json!(" ")).is_empty() && of(json!(null)).is_empty() && kinds(None).is_empty());
        assert!(goes_on(&json!({"tell": "beep"})) && !goes_on(&json!({"tell": "beep", "on": false})) && !goes_on(&json!({"until": "beep"})));
        assert_eq!(label(&json!({"action": "listen", "until": "beep, again"})), "Listen until a tone is heard or a sound comes again");
        assert!(Kind::Left.is(&Happened::Moves { to: Side::Left }) && !Kind::Left.is(&Happened::Moves { to: Side::Right }) && Kind::Sound.is(&Happened::Stops { lasted: 1.0 }));
    }

    #[test]
    fn of_words_that_grow_only_the_new_ones_are_read() {
        assert_eq!(more("Please write down", "Please, write down three twenty-one."), "… three twenty-one.");
        assert_eq!(more("Please write town", "Please write down three"), "Please write down three");
        assert_eq!(more("Please write do", "Please write down three"), "Please write down three");
        assert_eq!(more("", "Please"), "Please");
    }

    /// Plays, on the clock of this machine, what is asked of it.
    struct Plays {
        began: Instant,
        given: usize,
        /// From, to, in seconds: a tone; silence between them.
        tones: Vec<(f64, f64)>,
        /// When the first of each tone was given.
        out: Arc<Mutex<Vec<Instant>>>,
    }

    impl meccha_ears::Played for Plays {
        fn read(&mut self) -> meccha_ears::Result<Vec<f32>> {
            std::thread::sleep(Duration::from_millis(5));
            let rate = meccha_ears::RATE as f64;
            let upto = (self.began.elapsed().as_secs_f64() * rate) as usize;
            let sound: Vec<f32> = (self.given..upto)
                .flat_map(|i| {
                    let on = self.tones.iter().any(|t| (t.0..t.1).contains(&(i as f64 / rate)));
                    [if on { (i as f64 / rate * 880.0 * std::f64::consts::TAU).sin() as f32 * 0.3 } else { 0.0 }; 2]
                })
                .collect();
            self.given = upto;
            let mut out = self.out.lock().unwrap();
            while self.tones.get(out.len()).is_some_and(|t| t.0 * rate < upto as f64) {
                out.push(Instant::now());
            }
            Ok(sound)
        }
    }

    fn plays(tones: Vec<(f64, f64)>, dir: &Path) -> (Arc<Listening>, Arc<Mutex<Vec<Instant>>>) {
        let out = Arc::new(Mutex::new(Vec::new()));
        let given = out.clone();
        let opens = Box::new(move || Ok::<_, String>(Box::new(Plays { began: Instant::now(), given: 0, tones, out: given }) as Box<dyn meccha_ears::Played>));
        let options = Options { words: false, keep: None, scratch: dir.into() };
        (Arc::new(Listening::over(Target::Everything, options, opens, Box::new(|| unreachable!())).unwrap()), out)
    }

    fn goes(ctx: &ToolContext, ears: &Arc<Listening>, tell: &str, patience: f64) {
        let teller = Teller::begin(ctx, "Some Player", ears, kinds(Some(&json!(tell))), patience, &json!({}));
        let one = Going { name: "Some Player".into(), listening: ears.clone(), people: false, helper: false, teller: Some(teller) };
        going().get_or_insert_with(HashMap::new).insert(ctx.session_id.clone(), vec![one]);
    }

    /// A system that does not open the sound, as macOS while its question
    /// stands: the turn does not stay open for it, the agent is told when it
    /// begins, and the person's stop ends the waiting too.
    #[tokio::test(flavor = "multi_thread")]
    async fn waiting_for_the_system_holds_no_turn_and_its_end_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        for (id, begins) in [("listen-begins", true), ("listen-stopped", false)] {
            ctx.session_id = id.into();
            let (answer, asked) = std::sync::mpsc::channel::<()>();
            let opens: meccha_ears::listening::Opens = Box::new(move || {
                asked.recv().map_err(|e| e.to_string())?;
                Ok(Box::new(Plays { began: Instant::now(), given: 0, tones: Vec::new(), out: Arc::default() }) as Box<dyn meccha_ears::Played>)
            });
            let options = Options { words: false, keep: None, scratch: dir.path().into() };
            let starts = tokio::task::spawn_blocking(move || Listening::over(Target::Everything, options, opens, Box::new(|| unreachable!())));
            let ears = Arc::new(tokio::time::timeout(Duration::from_secs(10), starts).await.expect("the start holds the turn").unwrap().unwrap());
            goes(&ctx, &ears, "beep", 60.0);
            for_hands(id);
            tell_when_open(id, "Some Player", &ears);
            assert!(!registry::blocking(id), "the turn may end meanwhile");
            assert!(meccha_desk::hands::sounds(id).is_none(), "nothing is heard yet");
            assert_eq!(now(id), ["Some Player"], "the person sees it and can end it");
            assert!(waits_here(id).contains(&"Some Player".to_string()), "and that nothing is heard yet");
            if begins {
                answer.send(()).unwrap();
                let until = Instant::now() + Duration::from_secs(10);
                let mut told = Vec::new();
                while told.is_empty() && Instant::now() < until {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    told = registry::take_notices(id);
                }
                assert!(told.len() == 1 && told[0].contains("Listening to Some Player has begun"), "{told:?}");
                assert!(!waits_here(id).contains(&"Some Player".to_string()));
                assert!(registry::blocking(id) && meccha_desk::hands::sounds(id).is_some());
                stop(id);
            } else {
                let asked = Instant::now();
                stop(id);
                assert!(asked.elapsed() < Duration::from_millis(500), "the stop took {:?}", asked.elapsed());
                assert!(!ears.is_on(), "the sound goes on where a call still holds it");
                assert!(now(id).is_empty(), "the person still sees {:?}", now(id));
                let _ = answer.send(());
                tokio::time::sleep(Duration::from_millis(300)).await;
                let told = registry::take_notices(id);
                assert!(told.len() == 1 && told[0].contains("The person ended the listening"), "{told:?}");
            }
        }
    }

    /// Each beep is in the inbox moments after it was played, wakes a mind
    /// that thinks, and keeps the turn open; the person's stop ends it all.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_agent_is_told_at_once_and_only_of_what_it_asked() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        ctx.session_id = "listen-told".into();
        let session = ctx.session_id.clone();
        let (ears, out) = plays((0..10).map(|n| (0.6 + n as f64 * 0.4, 0.8 + n as f64 * 0.4)).collect(), dir.path());
        goes(&ctx, &ears, "beep", 60.0);
        for_hands(&session);
        assert_eq!((now(&session), now_here(&session)), (vec!["Some Player".to_string()], vec!["Some Player".to_string()]));
        assert!(registry::blocking(&session));
        let mut delays = Vec::new();
        for n in 0..10 {
            tokio::time::timeout(Duration::from_secs(20), registry::cuts_in(&session)).await.expect("it is told");
            delays.push(out.lock().unwrap()[n].elapsed().as_millis());
            let told = registry::take_notices(&session);
            assert_eq!(told.len(), 1, "{told:?}");
            assert!(told[0].starts_with("<monitor-event id=\"listening to Some Player\"") && told[0].contains("a tone: 880 Hz (A5)") && !told[0].contains("starts"), "{told:?}");
        }
        // An order of the hands hears the same.
        let heard = meccha_desk::hands::sounds(&session).unwrap();
        assert!(heard.iter().any(|s| matches!(&s.what, Happened::Tone { hz } if (hz[0] - 880.0).abs() < 5.0) && s.at.elapsed() < Duration::from_secs(2)), "{heard:?}");
        delays.sort();
        println!("from the sound taken in to the inbox: typical {} ms, worst {} ms", delays[5], delays[9]);
        assert!(delays[5] < 100, "{delays:?}");
        stop(&session);
        assert!(meccha_desk::hands::sounds(&session).is_none(), "nobody listens any more");
        assert!(!registry::blocking(&session) && now(&session).is_empty() && now_here(&session).iter().all(|n| n != "Some Player"));
        let told = registry::take_notices(&session);
        assert!(told.len() == 1 && told[0].contains("The person ended the listening to Some Player"), "{told:?}");
        stop(&session);
        assert!(registry::take_notices(&session).is_empty(), "where nothing was heard nothing is told");
    }

    /// Nothing comes: the turn does not stay open for ever.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_does_not_wait_for_ever() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        ctx.session_id = "listen-patience".into();
        let (ears, _) = plays(vec![], dir.path());
        goes(&ctx, &ears, "beep", 0.3);
        tokio::time::timeout(Duration::from_secs(20), registry::wait_for(&ctx.session_id)).await.unwrap();
        let told = registry::take_notices(&ctx.session_id).join("");
        assert!(told.contains("nothing came of what you wait for (a tone is heard)"), "{told}");
        assert!(!registry::blocking(&ctx.session_id) && !now(&ctx.session_id).is_empty());
        assert_eq!(leave(&ctx.session_id), ["Some Player"]);
    }

    #[tokio::test]
    async fn nothing_is_heard_without_the_person() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        ctx.session_id = "listen-unasked".into();
        ctx.permissions.set_mode(crate::config::PermissionMode::Default);
        let call = json!({"action": "listen", "program": "Some Player", "heard": true});
        let out = run(&ctx, &call, Desktop::default()).await;
        assert!(out.is_error && out.output.contains("not asked about"), "{}", out.output);
        let out = run(&ctx, &json!({"action": "listen", "on": false, "program": "Some Player"}), Desktop::default()).await;
        assert!(out.is_error && out.output.contains("Nothing is being listened to"), "{}", out.output);
        let out = run(&ctx, &json!({"action": "listen", "program": "browser"}), Desktop::default()).await;
        assert!(out.is_error && out.output.contains("has no page open"), "{}", out.output);
        assert!(now(&ctx.session_id).is_empty());
    }

    /// A model presses play and hears the result; then the person stops it.
    /// Only where a made-up loudspeaker is there (`ears.yml`).
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread")]
    async fn what_an_act_plays_is_heard_beside_it() {
        if std::env::var_os("MECCHA_EARS_TEST").is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        ctx.session_id = "listen-played".into();
        ctx.permissions.set_mode(crate::config::PermissionMode::BypassPermissions);
        let song = dir.path().join("song.wav");
        let mut file = meccha_ears::keep::Wav::create(&song).unwrap();
        file.add(&(0..48_000 * 3).flat_map(|i| [(i as f32 * 0.0576).sin() * 0.3; 2]).collect::<Vec<_>>()).unwrap();
        drop(file);
        let begin = run(&ctx, &json!({"action": "listen", "program": "EarsGamma", "on": true, "words": false, "keep": "heard.wav"}), Desktop::default()).await;
        assert!(!begin.is_error && begin.output.contains("beside everything else") && begin.output.contains("heard.wav"), "{}", begin.output);
        assert_eq!(now(&ctx.session_id), ["EarsGamma"]);
        let mut player = std::process::Command::new("paplay").arg("--client-name=EarsGamma").arg(&song).spawn().unwrap();
        let began = Instant::now();
        let heard = run(&ctx, &json!({"action": "wait", "until": "quiet"}), Desktop::default()).await;
        println!("{} after {:.1} s", heard.output, began.elapsed().as_secs_f64());
        assert!(!heard.is_error && heard.output.contains("Heard EarsGamma") && heard.output.contains(" Hz A4"), "{}", heard.output);
        assert!((3.0..9.0).contains(&began.elapsed().as_secs_f64()));
        let _ = player.wait();
        let silent = run(&ctx, &json!({"action": "listen", "seconds": 1}), Desktop::default()).await;
        assert!(silent.output.contains("Nothing was heard") && silent.output.contains("no sound open"), "{}", silent.output);
        // The next sound wakes the agent, and the words of the call say so.
        let told = run(&ctx, &json!({"action": "listen", "tell": "beep, stop"}), Desktop::default()).await;
        assert!(told.output.contains("The moment a tone is heard or a sound stops"), "{}", told.output);
        let mut player = std::process::Command::new("paplay").arg("--client-name=EarsGamma").arg(&song).spawn().unwrap();
        let began = Instant::now();
        tokio::time::timeout(Duration::from_secs(10), registry::cuts_in(&ctx.session_id)).await.expect("it is told");
        println!("from the start of the player to the inbox: {} ms: {:?}", began.elapsed().as_millis(), registry::take_notices(&ctx.session_id));
        let _ = player.wait();
        stop(&ctx.session_id);
        assert!(now(&ctx.session_id).is_empty());
        assert!(run(&ctx, &json!({"action": "listen", "on": false}), Desktop::default()).await.is_error);
        assert!(std::fs::metadata(dir.path().join("heard.wav")).unwrap().len() > 48_000 * 4 * 3);
    }
}
