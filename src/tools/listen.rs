//! `listen`, an action of `Computer`: what the computer plays, as words with
//! their times and as facts. The hearing itself is the crate `meccha-ears`,
//! which cannot open a microphone; here is what a call means, whom the
//! person is asked about, and what the answer says.
//!
//! `Computer` hands a call over with what it knows of the desktop:
//! [`placed`] before the person is asked, [`run`] after.

use super::{so_far, ToolContext, ToolOutcome};
use crate::permissions::Decision;
use meccha_ears::{say, Listening, Options, Target};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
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

/// The parameters it adds, as `Computer`'s table takes them.
pub const SAID: &[(&str, &str, &str)] = &[
    ("program", "string", "listen: whose sound, e.g. \"Firefox\"."),
    ("until", "string", "listen: \"quiet\", \"sound\", or words that are said."),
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

/// Whether a call of `Computer` is for this file.
pub fn is(input: &Value) -> bool {
    match input.get("action").and_then(Value::as_str).unwrap_or("").trim().to_lowercase().as_str() {
        "listen" | "hear" => true,
        "wait" => input.get("until").is_some_and(Value::is_string),
        _ => false,
    }
}

// ── Listenings that go on ───────────────────────────────────────────────

struct Going {
    name: String,
    listening: Arc<Listening>,
    /// Others in a call are heard.
    people: bool,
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

/// What this session hears just now, for its state line: "Firefox".
pub fn now(session: &str) -> Vec<String> {
    let all = going();
    all.iter().filter_map(|a| a.get(session)).flatten().filter(|g| g.listening.is_on()).map(|g| g.name.clone()).collect()
}

/// The person's stop, or the end of a session: nothing is heard any more, and
/// what was not told yet is gone with its files.
pub fn stop(session: &str) {
    let gone = going().as_mut().and_then(|all| all.remove(session));
    drop(gone);
    asked().retain(|(s, _, _)| s != session);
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
    let starts = input.get("on") == Some(&json!(true));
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
    let running = meccha_ears::running().unwrap_or_default();
    let of = |program: &str| meccha_ears::who::means(&name, &[program]);
    if everything {
        let people = running.iter().any(|r| r.playing && for_calls(&r.name)) || desktop.windows.iter().any(|(_, title)| shows_a_call(title));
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
    if placed.get("on") == Some(&json!(true)) {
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
    match input.get("until").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty()) {
        Some("quiet") => format!("Listen{to} until it is quiet"),
        Some("sound") => format!("Listen{to} until something is heard"),
        Some(words) => format!("Listen{to} until \"{words}\" is said"),
        None => format!("Listen{to}"),
    }
}

// ── The call ────────────────────────────────────────────────────────────

enum Until {
    Time,
    Quiet,
    Sound,
    Words(String),
}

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

/// Blocks until what is waited for has come.
fn wait(ears: &Listening, until: &Until, seconds: Option<f64>, stop: &AtomicBool) -> End {
    let began = Instant::now();
    let limit = match until {
        Until::Time => Some(seconds.unwrap_or(SECONDS)),
        Until::Quiet => seconds,
        Until::Sound | Until::Words(_) => Some(seconds.unwrap_or(PATIENCE)),
    };
    ears.eager(matches!(until, Until::Words(_)));
    let end = loop {
        if stop.load(Ordering::Relaxed) {
            break End::Stopped;
        }
        let came = match until {
            Until::Time => false,
            Until::Quiet => !ears.in_doubt() && ears.quiet_for().is_some_and(|q| q >= if ears.open() == Some(false) { QUIET.0 } else { QUIET.1 }),
            // Also what came just before the question.
            Until::Sound => ears.anything_new(),
            Until::Words(words) => ears.said(words),
        };
        if came {
            break End::Came;
        }
        if matches!(until, Until::Words(_)) && !ears.writes() {
            break End::Mute;
        }
        let passed = began.elapsed().as_secs_f64();
        if matches!(until, Until::Quiet) && ears.in_doubt() && passed >= UNSURE && ears.quiet_for().is_none_or(|q| q >= UNSURE) {
            break End::Unsure;
        }
        if matches!(until, Until::Quiet) && seconds.is_none() && ears.last_heard().is_none() && passed >= PATIENCE {
            break End::NeverBegan;
        }
        if limit.is_some_and(|l| passed >= l) || !ears.is_on() {
            break End::Time;
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    ears.eager(false);
    end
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
                let latest = ears.latest().map(|l| format!(" · {}", tail(&l, 90))).unwrap_or_default();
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
async fn may_keep(ctx: &ToolContext, path: &std::path::Path, name: &str) -> Result<Option<String>, String> {
    use crate::ui::PermissionChoice;
    let input = json!({"file_path": path.display().to_string(), "content": format!("(the sound of {name}, as it is heard)")});
    match ctx.permissions.check("Write", &input) {
        Decision::Allow => Ok(None),
        Decision::Deny(why) => Err(crate::ui::rule_denial_message(&why)),
        Decision::Ask(why) if !ctx.interactive => Err(crate::ui::unattended_denial_message("Write", &why, "")),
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
            let choice = ctx.prompter.permission(crate::ui::PermissionAsk { asker, tool: "Write", input: &input, reason: &why, while_there: false }).await;
            tell(false);
            match choice {
                PermissionChoice::Allow => Ok(None),
                PermissionChoice::AllowAlways => {
                    ctx.permissions.remember_session("Write", &input);
                    Ok(None)
                }
                PermissionChoice::AllowWithNote { note, always } => {
                    if always {
                        ctx.permissions.remember_session("Write", &input);
                    }
                    Ok(Some(note))
                }
                PermissionChoice::DenyWithFeedback(why) => Err(crate::ui::denial_message("Write", Some(&why))),
                PermissionChoice::Interrupt => Err(crate::ui::interrupted_denial_message("Write")),
                PermissionChoice::Deny | PermissionChoice::Away => Err(crate::ui::denial_message("Write", None)),
            }
        }
    }
}

fn scratch(ctx: &ToolContext) -> PathBuf {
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
    let until = match input.get("until").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty()) {
        None => Until::Time,
        Some(u) => match u.to_lowercase().as_str() {
            "quiet" | "silence" | "silent" => Until::Quiet,
            "sound" | "a sound" | "anything" => Until::Sound,
            _ => Until::Words(u.to_string()),
        },
    };
    let stays = input.get("on") == Some(&json!(true));
    let wants_words = input.get("words") != Some(&json!(false)) || matches!(until, Until::Words(_));
    let page = if it.own { page(&session).await } else { String::new() };
    let (mut kept, mut note) = (None, None);
    let ears = if it.going {
        on(&session, Some(&it.name)).map(|(_, l, _)| l).ok_or("The listening has just ended. Make the call again")?
    } else {
        if let Some(path) = input.get("keep").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()) {
            let path = crate::config::resolve_user_path(path, &ctx.cwd);
            let path = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) { path } else { path.with_extension("wav") };
            note = may_keep(ctx, &path, &it.name).await?;
            kept = Some(path);
        }
        let options = Options { words: wants_words, keep: kept.clone(), scratch: scratch(ctx) };
        let target = it.target.clone();
        let mut starts = tokio::task::spawn_blocking(move || Listening::start(target, options, Box::new(|| crate::dictate::engine().scribe(None))));
        let started = loop {
            tokio::select! {
                started = &mut starts => break started,
                _ = tokio::time::sleep(Duration::from_secs(2)) => so_far::says(|| if cfg!(target_os = "macos") { "Waiting for macOS: it asks whether the system's sound may be recorded".into() } else { format!("Opening the sound of {}", it.name) }),
            }
        };
        let ears = Arc::new(started.map_err(|e| e.to_string())??);
        if stays {
            let mut all = going();
            let mine = all.get_or_insert_with(HashMap::new).entry(session.clone()).or_default();
            mine.retain(|g| g.name != it.name);
            mine.push(Going { name: it.name.clone(), listening: ears.clone(), people: it.people });
        }
        ears
    };
    let mut saved = kept.map(|p| format!("\n\nThe sound is saved to {}.", p.display())).unwrap_or_default();
    if let Some(note) = note {
        saved += &format!("\n{} {note}", crate::ui::USER_APPROVED_NOTE_PREFIX);
    }
    // Begun, and nothing to wait for: the next act can make the sound.
    if stays && matches!(until, Until::Time) && number(input, "seconds").is_none() {
        let from = if it.going { "Still listening" } else { "Listening" };
        let mut out = format!("{from} to {} beside everything else. Go on with the next action; listen again gives what was heard since, on:false ends it.", it.name);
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
    let at_once = it.going && matches!(until, Until::Time) && number(input, "seconds").is_none();
    let (seconds, words) = (number(input, "seconds"), if let Until::Words(w) = &until { w.clone() } else { String::new() });
    let quiet = matches!(until, Until::Quiet);
    let (end, heard) = beside(&it.name, &ears, move |ears, stop| {
        let end = if at_once { End::Came } else { wait(ears, &until, seconds, stop) };
        if !lasts {
            ears.end();
        }
        // What a call that was stopped has heard is handed back by itself.
        if end == End::Stopped {
            return None;
        }
        // The first time the model has to be loaded; after that words come
        // faster than they are said.
        Some((end, ears.heard(Duration::from_secs_f64(60.0 + ears.seconds()), stop)))
    })
    .await?
    .ok_or("Stopped.")?;
    let mut text = String::new();
    let mut failed = false;
    match end {
        End::Came | End::Stopped => {}
        End::Mute => {
            failed = true;
            text += &format!("\"{words}\" cannot be waited for: no words are written down here.\n");
        }
        End::Unsure => text += "It cannot be told from here whether it is quiet.\n",
        End::NeverBegan => text += &format!("Nothing began to play within {}, so there was no end to wait for.\n", say::length(PATIENCE)),
        End::Time if !words.is_empty() => {
            failed = true;
            text += &format!("\"{words}\" was not heard within {}. Here is what was; seconds waits longer.\n", say::length(heard.to - heard.from));
        }
        End::Time if quiet => text += "It did not get quiet.\n",
        End::Time => {}
    }
    text += &say::told(&heard, &it.name);
    text += &page;
    text += &saved;
    if lasts && heard.ended.is_none() {
        text += "\n\nListening goes on; on:false ends it.";
    } else if lasts {
        forget(&session, &it.name);
    }
    note_provenance(ctx, input, &text);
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
    forget(&ctx.session_id, &name);
    let heard = beside(&name, &ears, |ears, stop| {
        ears.close();
        ears.heard(Duration::from_secs_f64(60.0 + ears.seconds()), stop)
    })
    .await?;
    let text = format!("{}\n\nListening to {name} has ended.", say::told(&heard, &name));
    note_provenance(ctx, input, &text);
    Ok(ToolOutcome::ok(text))
}

/// What is said in a video is somebody else's words: the session is marked
/// by them as it is by a web page's.
fn note_provenance(ctx: &ToolContext, input: &Value, text: &str) {
    ctx.state.memory.taint();
    let mut o = crate::evidence::observe("", TOOL, input, text, false, &ctx.cwd, &|_| true);
    o.untrusted = true;
    o.source = "what the computer plays".into();
    o.content = Some(text.chars().take(crate::evidence::WEB_CONTENT_CAP).collect());
    ctx.state.observations.lock().unwrap_or_else(|p| p.into_inner()).record(o);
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
        out += &format!(
            "\n\nThe page has subtitles ({}). Where only the words matter, reading them is faster than listening; in Browser run: (async () => {{ const t = [...document.querySelectorAll(\"video,audio\")].flatMap(m => [...m.textTracks])[0]; t.mode = \"hidden\"; await new Promise(r => setTimeout(r, 1500)); return [...t.cues].map(c => Math.round(c.startTime) + \" s \" + c.text).join(\"\\n\") }})()",
            languages.join(", ")
        );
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
        assert!(said.contains("is muted") && said.contains("subtitles (English, Deutsch)") && said.contains("textTracks"), "{said}");
        assert!(about_players(&json!([{"paused": true, "muted": false, "subtitles": []}])).contains("is paused"));
        assert_eq!(about_players(&json!([{"paused": false, "muted": false, "subtitles": []}])), "");
        assert_eq!(about_players(&json!([])), "");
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
        stop(&ctx.session_id);
        assert!(now(&ctx.session_id).is_empty());
        assert!(run(&ctx, &json!({"action": "listen", "on": false}), Desktop::default()).await.is_error);
        assert!(std::fs::metadata(dir.path().join("heard.wav")).unwrap().len() > 48_000 * 4 * 3);
    }
}
