//! Record: a film of a window, the browser's page, a screen or one of Meccha's
//! own terminals, taken while the agent works there (the film is made in
//! `meccha_watch::record`).
//!
//! It never runs unseen: the person reads that it began and where it goes, the
//! footer says it as long as it lasts, their stop ends it, and so does the end
//! of the agent's reply, unless it was begun for something they do themselves.
//! However it ends, what was recorded until then is a finished film.
//!
//! What it shows is the agent's choice at any moment: one source after the
//! other, or several side by side. It is told when the film cannot see what it
//! shows, and when it works where the film does not look.

mod console;
pub(crate) mod page;

use super::watch::{self, Source};
use super::{mark, registry, terminal, AppState, ToolContext, ToolOutcome};
use crate::config::resolve_user_path;
use crate::kept::{self, Shown};
use crate::provider::ToolDef;
use crate::voice::talk::mouth::{self, Mouth};
use futures_util::future::BoxFuture;
use meccha_watch::record::{self as film, Done, Hidden, Lies, Looking, Mark, Place, Recording, Step, STILL};
use meccha_watch::stream::{Look, Views};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

pub const NAME: &str = "Record";
/// How long Meccha's own end waits for its films.
const AT_THE_END: Duration = Duration::from_secs(5);

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        NAME,
        "Films whatever is to be seen on this computer while you work there with your other tools: a walkthrough, a how-to, or proof of what happened. It goes on beside your work until end.\n\
         begin starts it: of says what, to is the .mp4 file. Open everything and try the steps first, so that the film shows only what it is about. chapter before each step: title names it, say is a sentence that is spoken over it, in the language of the text; with captions the title stands under the picture too. Then do the step; a chapter lasts as long as its sentence or its caption needs, and you never wait for it. end finishes the file.\n\
         of can change at any moment, with a chapter or with show in the middle of one, also to a window that opened just now, and back. A list shows several side by side.\n\
         What you do in a chapter is shown while its sentence is spoken, in the order you do it, and the pointer goes there first; where the sentence is longer, the result stays until it is over. What comes of every press is seen for a moment, also of several in one call: wait for nothing in between. close brings one place near, marks point at things as Mark does, until the next chapter or show: use them wherever a viewer would have to search. Where the result stands somewhere else, show that.\n\
         While nothing changes the film stands still after two seconds: your thinking is not in it. real_time leaves nothing out and puts nothing in, for proof and where time itself matters.\n\
         Choose what serves the film: one window, or the whole desktop and all on it. Tokens and names are in the film: look at it with Watch before you hand it on. For others, cover writes a second film with solid black in the places you say (film, to, hide); titles, captions and spoken words are not covered by that.\n\
         It is without the computer's own sound unless sound is true: begin with that where what is heard matters. Then everything this computer plays is in it, whichever program it comes from, so also music or a call of the person's; it is quieter while a sentence is spoken, and silent where the film waits for one. As long as something sounds, nothing is left out.",
        json!({
            "type": "object",
            "properties": {
                "do": {"type": "string", "enum": ["begin", "chapter", "show", "end", "cover"]},
                "of": {"type": ["string", "array"], "items": {"type": "string"}, "description": "What the film shows from now on: a window's title or program, \"browser\" for the page you work in, with its address over it, a tab's title, \"terminal\" for your own, the id of a terminal or background command, \"screen\", \"screen 2\" or \"all screens\"."},
                "to": {"type": "string", "description": "begin and cover: the .mp4 file to make. One that is there stays as it is: another take gets a name of its own, and the earlier one is kept until the new one is seen to be better."},
                "film": {"type": "string", "description": "cover: the film to cover places in. It stays as it is."},
                "hide": {"type": "array", "description": "cover: what is not to be seen.", "items": {"type": "object", "properties": {
                    "from": {"type": "number", "description": "Seconds of the film."},
                    "until": {"type": "number", "description": "Seconds of the film."},
                    "at": {"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "[x, y, width, height] in the film's own pixels."}
                }, "required": ["from", "until", "at"]}},
                "title": {"type": "string", "description": "The name of the chapter that begins now, a few words. With begin: of the first one."},
                "say": {"type": "string", "description": "What is spoken from now on: one or two short sentences."},
                "seconds": {"type": "number", "description": "How long this chapter is to be seen at least, for a film of a certain length."},
                "close": {"type": ["array", "string"], "items": {"type": "number"}, "description": "[x, y, width, height] in the last picture you were shown of the whole window or page, or the words there."},
                "marks": {"type": "array", "description": "They do not move with a page that scrolls.", "items": {"type": "object", "properties": {
                    "do": {"type": "string", "enum": mark::KINDS.iter().map(|k| k.0).filter(|k| *k != "cover").collect::<Vec<_>>()},
                    "at": {"type": ["array", "string"], "items": {"type": "number"}, "description": "As for close."},
                    "text": {"type": "string", "description": "Words beside it, or the number."},
                    "color": {"type": "string"}
                }, "required": ["do", "at"]}},
                "sound": {"type": "boolean", "description": "begin: what the computer plays is heard in the film. All of it, never a microphone. The person may be asked."},
                "captions": {"type": "boolean", "description": "begin: the title of each chapter stands in a strip under the picture."},
                "real_time": {"type": "boolean", "description": "begin: leave out nothing, also when nothing changes."},
                "goes_on": {"type": "boolean", "description": "begin: it goes on after your reply, because the person does something themselves now. Without it your reply ends it."}
            },
            "required": ["do"]
        }),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Do {
    Begin,
    Chapter,
    Show,
    End,
    Cover,
}

fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input[key].as_str().map(str::trim).filter(|t| !t.is_empty())
}

/// What is to be shown, each by its name. Small models send a list as text.
fn wanted(input: &Value) -> Vec<String> {
    let list = |v: &Value| v.as_array().map(|all| all.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>());
    let all = match &input["of"] {
        Value::String(one) => serde_json::from_str::<Value>(one).ok().as_ref().and_then(list).unwrap_or_else(|| vec![one.clone()]),
        other => list(other).unwrap_or_default(),
    };
    let mut out: Vec<String> = Vec::new();
    for one in all.iter().map(|one| one.trim()).filter(|one| !one.is_empty()) {
        if !out.iter().any(|had| had == one) {
            out.push(one.to_string());
        }
    }
    out
}

fn asked(input: &Value) -> Option<Do> {
    match text(input, "do").map(str::to_lowercase).as_deref() {
        Some("begin" | "start") => Some(Do::Begin),
        Some("chapter" | "step" | "say") => Some(Do::Chapter),
        Some("show" | "switch") => Some(Do::Show),
        Some("end" | "stop" | "finish") => Some(Do::End),
        Some("cover" | "hide") => Some(Do::Cover),
        Some(_) => None,
        None if !wanted(input).is_empty() && text(input, "to").is_some() => Some(Do::Begin),
        None if text(input, "title").or(text(input, "say")).is_some() => Some(Do::Chapter),
        None if !wanted(input).is_empty() => Some(Do::Show),
        None => None,
    }
}

/// The file a call begins; what is allowed and what is written are the same.
fn file(input: &Value) -> Option<String> {
    let to = text(input, "to")?;
    let path = Path::new(to);
    Some(if path.extension().is_some() { to.to_string() } else { path.with_extension("mp4").display().to_string() })
}

pub fn access(input: &Value) -> registry::Access {
    match asked(input) {
        Some(Do::Begin) => registry::Access::Makes { file: file(input).unwrap_or_default(), from: Vec::new() },
        Some(Do::Cover) => registry::Access::Makes { file: file(input).unwrap_or_default(), from: text(input, "film").map(str::to_string).into_iter().collect() },
        // Not understood: every file it names counts.
        None if text(input, "to").or(text(input, "film")).is_some() => registry::Access::Makes { file: file(input).unwrap_or_default(), from: text(input, "film").map(str::to_string).into_iter().collect() },
        _ => registry::Access::ReadOnly,
    }
}

pub fn label(input: &Value) -> String {
    let all = || Some(wanted(input).join(" and ")).filter(|all| !all.is_empty());
    let words = |key: &str| text(input, key).map(str::to_string);
    match asked(input) {
        Some(Do::Begin) => all(),
        Some(Do::Chapter) => words("title").or_else(|| words("say")),
        Some(Do::Show) => all().or_else(|| words("close")),
        Some(Do::Cover) => words("film"),
        Some(Do::End) => Some("end".into()),
        None => None,
    }.unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Of {
    Window,
    Screen,
    Page,
    /// A terminal or a command of Meccha's own, which has no window.
    Terminal,
}

/// One thing the film shows.
struct Part {
    /// For the person.
    name: String,
    of: Of,
    /// The window's own number.
    window: Option<u64>,
    /// What tells it from everything else, also from what has the same name.
    which: String,
    sits: watch::Sits,
    /// Others the same words would have fitted.
    others: Vec<String>,
    /// What of it the film cannot show.
    note: String,
    /// What stands on it, where it is drawn here.
    stands: Option<console::Stands>,
}

/// What the film shows now.
struct On {
    name: String,
    parts: Vec<Part>,
    /// Where each of several is in the picture.
    lies: Arc<Mutex<Lies>>,
    /// Where the agent worked outside of it, as far as it was told.
    told: Mutex<Vec<&'static str>>,
}

impl On {
    /// Puts what was found into one picture. `within`: the size of the film.
    fn new(found: Vec<(Part, watch::Opens)>, within: Option<(u32, u32)>) -> Result<(On, watch::Opens), String> {
        let (parts, mut opens): (Vec<Part>, Vec<watch::Opens>) = found.into_iter().unzip();
        let name = parts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(" and ");
        let (opens, lies) = match opens.len() {
            0 => return Err("of is missing: a window's title or program, browser, terminal, or screen.".into()),
            1 => (opens.remove(0), Arc::default()),
            _ => film::beside(parts.iter().map(|p| p.name.clone()).zip(opens).collect(), within),
        };
        Ok((On { name, parts, lies, told: Mutex::default() }, opens))
    }

    /// The agent acts where the film does not look. It may mean to: told once.
    fn elsewhere(&self, session: &str, place: &'static str) {
        let mut told = lock(&self.told);
        if !told.contains(&place) {
            told.push(place);
            registry::post_notice(session, format!("{EVENT}The film shows {}, and you are working in {place}. If that belongs in the film, show with of puts it there.\n</monitor-event>", self.name));
        }
    }
}

const EVENT: &str = "<monitor-event id=\"recording\">\n";

/// Tells the agent when what the film shows cannot be seen any more.
struct Heeded {
    views: Box<dyn Views>,
    session: String,
    name: String,
    unseen: Option<Instant>,
    told: bool,
    /// Since when its pictures are black, and whether that was told.
    black: Option<Instant>,
    told_black: bool,
}

/// Nothing but black. What the system or a program does not let be filmed
/// mostly comes out so.
fn is_black(image: &image::RgbImage) -> bool {
    image.as_raw().iter().step_by(61).all(|v| *v < 6)
}

impl Heeded {
    fn of(session: &str, name: &str, opens: watch::Opens) -> watch::Opens {
        let (session, name) = (session.to_string(), name.to_string());
        Box::new(move || Ok(Box::new(Heeded { views: opens()?, session, name, unseen: None, told: false, black: None, told_black: false }) as Box<dyn Views>))
    }

    fn tells(&self, what: &str) {
        // Only what is in the film now.
        if mine(&self.session).is_some_and(|one| lock(&one.on).parts.iter().any(|p| p.name == self.name)) {
            registry::post_notice(&self.session, format!("{EVENT}The film goes on, but {what}. show with of puts something else into it.\n</monitor-event>"));
        }
    }
}

impl Views for Heeded {
    fn next(&mut self) -> Look {
        /// Something that lies over it for a moment is no news.
        const A_WHILE: Duration = Duration::from_millis(1_000);
        let look = self.views.next();
        match &look {
            Look::New(_, image) => {
                (self.unseen, self.told) = (None, false);
                self.black = is_black(image).then(|| self.black.unwrap_or_else(Instant::now));
                self.told_black &= self.black.is_some();
            }
            Look::Same(_) => {}
            Look::Unseen(_, why) => {
                let since = *self.unseen.get_or_insert_with(Instant::now);
                if !self.told && since.elapsed() > A_WHILE {
                    self.told = true;
                    self.tells(&format!("{} cannot be seen: {why}. That time is not in it", self.name));
                }
            }
            Look::Gone(why) => self.tells(&format!("{} is gone{}. Its last picture stands", self.name, if why.is_empty() { String::new() } else { format!(": {why}") })),
        }
        if !self.told_black && self.black.is_some_and(|since| since.elapsed() > A_WHILE) {
            self.told_black = true;
            self.tells(&format!("{} comes out all black: its program or the system may not let it be filmed, as with protected video", self.name));
        }
        look
    }
}

/// One film that is being made.
struct Going {
    session: String,
    helper: bool,
    /// What it shows now.
    on: Mutex<Arc<On>>,
    path: PathBuf,
    shown: String,
    goes_on: bool,
    film: Mutex<Option<Recording>>,
    /// How large its picture is.
    size: OnceLock<(u32, u32)>,
    captions: bool,
    /// Who has spoken in it.
    voices: Mutex<Vec<String>>,
    state: Arc<AppState>,
}

static GOING: Mutex<Vec<Arc<Going>>> = Mutex::new(Vec::new());

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|p| p.into_inner())
}

fn mine(session: &str) -> Option<Arc<Going>> {
    lock(&GOING).iter().find(|one| one.session == session).cloned()
}

/// Takes those out of what goes on: each is ended once.
fn taken(which: impl Fn(&Going) -> bool) -> Vec<Arc<Going>> {
    let mut all = lock(&GOING);
    let (out, stay): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|one| which(one));
    *all = stay;
    drop(all);
    if !out.is_empty() {
        registry::bump();
    }
    out
}

impl Going {
    /// Something is about to be done in it. Never waits.
    fn acts(&self) {
        let Ok(film) = self.film.try_lock() else { return };
        if let Some(film) = &*film {
            film.acts();
        }
    }

    fn name(&self) -> String {
        lock(&self.on).name.clone()
    }

    /// Its time as it was asked for, or what somebody needs to take it in.
    fn least(&self, step: Step, seconds: Option<f64>) -> Step {
        let shows = if step.close.is_some() || !step.marks.is_empty() { SHOWS } else { 0.0 };
        let least = seconds.unwrap_or(if self.captions { reads(&step.title) } else { 0.0 }.max(shows));
        Step { least: least.min(600.0), ..step }
    }

    /// A chapter, or another look in the middle of one: of what it showed, or
    /// of something that was found.
    fn goes(&self, input: &Value, session_dir: &Path, found: Option<Vec<(Part, watch::Opens)>>, words: Option<Words>) -> Result<String, String> {
        let film = lock(&self.film);
        let film = film.as_ref().ok_or("The recording has ended already.")?;
        let was = lock(&self.on).clone();
        let new = match found {
            // The same again: nothing is opened anew.
            Some(found) if !found.iter().map(|(p, _)| &p.which).eq(was.parts.iter().map(|p| &p.which)) => {
                let (on, opens) = On::new(found, Some(film.picture()))?;
                let looking = Looking::at(opens).map_err(|why| format!("{} cannot be filmed: {why}", on.name))?;
                Some((Arc::new(on), looking))
            }
            _ => None,
        };
        let on = new.as_ref().map_or_else(|| was.clone(), |(on, _)| on.clone());
        let step = looks(input, session_dir, &on)?;
        let (changes, mut note) = (new.is_some(), String::new());
        let of = new.map(|(on, looking)| {
            let ((w, h), (fw, fh)) = (looking.size(), film.picture());
            let part = if on.parts.len() > 1 { lock(&on.lies).times } else { (fw as f32 / w.max(1) as f32).min(fh as f32 / h.max(1) as f32) };
            if part < 0.8 {
                note = format!(" It is shown {part:.1} times as large as it is; close brings a place near.");
            }
            for part in on.parts.iter().filter(|p| !p.others.is_empty()) {
                note += &format!(" This is {}; the same words fit {} too.", part.name, part.others.join(", "));
            }
            note.extend(on.parts.iter().map(|p| p.note.as_str()));
            looking
        });
        let said = match words {
            Some((title, say, seconds)) => chapter(film, self.least(Step { title, ..step }, seconds), of, say.as_deref(), &self.voices, spoken)?,
            None => {
                let close = step.close.is_some();
                let begun = film.shows(step, of, false)?;
                format!("The film shows {} from {} on.{}", on.name, clock(begun.at), if close { nearer(begun.times) } else { String::new() })
            }
        };
        if changes {
            *lock(&self.on) = on.clone();
            registry::bump();
            watch::chat(format!("The recording shows {} now.", on.name));
        }
        Ok(said + &note)
    }

    /// Finishes the film. Takes as long as putting it together does.
    fn ends(&self) -> Result<(String, Done), String> {
        let film = lock(&self.film).take().ok_or("The recording has ended already.")?;
        // What it shows is of no matter any more.
        registry::drop_notices(&self.session, &format!("{EVENT}The film "));
        let done = film.end()?;
        self.state.read_files.lock().unwrap_or_else(|p| p.into_inner()).insert(self.path.clone());
        self.state.mark_edited(&self.path);
        Ok((told(&self.shown, &done, &lock(&self.voices)), done))
    }

    /// The same where no call waits for it: the person reads how it went.
    fn ends_by_itself(&self, why: &str) -> String {
        let said = match self.ends() {
            Ok((said, _)) => said,
            Err(why) => why,
        };
        watch::chat(format!("The recording of {} ended{why}. {}", self.name(), said.lines().next().unwrap_or_default()));
        said
    }
}

fn clock(seconds: f64) -> String {
    let all = seconds.round() as u64;
    format!("{}:{:02}", all / 60, all % 60)
}

/// What the agent has to know of a finished film.
fn told(shown: &str, done: &Done, voices: &[String]) -> String {
    let mut out = format!("The film is {shown}: {}, {}x{}.", clock(done.seconds), done.size.0, done.size.1);
    if !done.chapters.is_empty() {
        let all: Vec<String> = done.chapters.iter().map(|c| format!("{} {}", clock(c.at), c.title)).collect();
        out += &format!("\nChapters: {}.", all.join("; "));
    }
    if !voices.is_empty() {
        out += &format!("\nSpoken by {}.", voices.join(" and "));
    }
    if let Some(sound) = &done.sound {
        out += &if sound.seconds > 0.0 { format!("\nWhat the computer played is in it, {:.0} s of sound.", sound.seconds.max(1.0)) } else { "\nNothing that the computer played is in it.".to_string() };
        if let Some(why) = &sound.why {
            out += &format!(" Of the computer's sound something may be missing: {}.", why.trim_end_matches('.'));
        }
    }
    if done.left_out >= 1.0 {
        out += &format!("\nNot in it: {:.0} s in which nothing changed (a standstill lasts two seconds in a film; real_time keeps all of it).", done.left_out);
    }
    if done.held >= 1.0 {
        out += &format!("\nFor {:.0} s of it the last picture stands, until a chapter had its time.", done.held);
    }
    if !done.outside.is_empty() {
        let all: Vec<String> = done.outside.iter().map(|at| clock(*at)).collect();
        out += &format!("\nAt {} something was pressed beside what was shown close: nobody can see it there.", all.join(", "));
    }
    for gap in done.unseen.iter().filter(|gap| gap.seconds >= 0.5) {
        out += &format!("\nAt {} there are {:.0} s missing: {}.", clock(gap.at), gap.seconds.max(1.0), gap.why);
    }
    if let Some(why) = &done.over {
        out += &format!("\nIt ended before you ended it{}.", if why.is_empty() { String::new() } else { format!(": {why}") });
    }
    if !done.in_browsers {
        out += "\nBrowsers do not play it, players do: the ffmpeg on this computer cannot write the other kind. Tell the person.";
    }
    out + "\nLook at it with Watch before you hand it on."
}

/// A sentence as sound, and whose voice it is. How long it takes is known from
/// the sound alone.
struct Spoken {
    rate: u32,
    sound: Vec<f32>,
    by: String,
}

/// Who speaks is not chosen here.
fn spoken(sentence: &str) -> Result<Spoken, String> {
    /// Kept: beginning anew takes most of a second on some systems.
    static MOUTH: Mutex<Option<Box<dyn Mouth>>> = Mutex::new(None);
    let language = crate::voice::aloud::detect(sentence).unwrap_or("en");
    let (mut rate, mut sound) = (0, Vec::new());
    let mut mouth = lock(&MOUTH);
    let mouth = mouth.get_or_insert_with(mouth::unhurried);
    mouth.say(sentence, language, &mut |r: u32, piece: &[f32]| {
        rate = r;
        sound.extend_from_slice(piece);
        true
    }).map_err(|e| e.to_string())?;
    if rate == 0 || sound.is_empty() { Err("the voice gave no sound".into()) } else { Ok(Spoken { rate, sound, by: mouth.who() }) }
}

/// Seconds somebody needs to find what is shown close or marked.
const SHOWS: f64 = 3.0;

/// Seconds somebody needs to read a title.
fn reads(title: &str) -> f64 {
    (1.0 + 0.4 * title.split_whitespace().count() as f64).max(2.5)
}

/// How near it is shown, for the agent.
fn nearer(times: f32) -> String {
    if times > 1.0 {
        format!(" It is shown {times:.1} times as large.")
    } else {
        " It is not shown closer: the place, with its name and what is written beside it, takes nearly all of the picture.".into()
    }
}

/// Begins a chapter; gives what is to be told of it.
fn chapter(film: &Recording, mut step: Step, of: Option<Looking>, say: Option<&str>, voices: &Mutex<Vec<String>>, voice: impl Fn(&str) -> Result<Spoken, String>) -> Result<String, String> {
    let (title, close, mut by) = (step.title.clone(), step.close.is_some(), None);
    let mut note = String::new();
    match say.map(voice) {
        None => {}
        Some(Ok(said)) => {
            note = format!(" Its sentence takes {:.0} s: do the step now, it is seen while that is spoken, and the next chapter waits for the end of it by itself.", said.sound.len() as f64 / f64::from(said.rate));
            (step.sound, by) = (Some((said.rate, said.sound)), Some(said.by));
        }
        // The film is worth having without it.
        Some(Err(why)) => note = format!(" Nothing is spoken: {why}."),
    }
    let begun = film.shows(step, of, true)?;
    if let Some(by) = by {
        let mut all = lock(voices);
        if !all.contains(&by) {
            all.push(by);
        }
    }
    if close {
        note += &nearer(begun.times);
    }
    if let Some(why) = begun.uncaptioned {
        note += &format!(" No caption is shown: {why}.");
    }
    Ok(format!("\"{title}\" begins at {}.{note}", clock(begun.at)))
}

/// The newest whole picture the agent was shown of what is filmed: its places
/// are said in that. `words`: those a place is looked for by.
fn seen(session_dir: &Path, part: &Part, words: &[String]) -> Option<Shown> {
    let (of, name) = (part.of, part.name.as_str());
    if let Some(stands) = &part.stands {
        let stands = lock(stands).clone();
        return (stands.size.0 > 0).then(|| Shown { seen: stands.size, words: stands.words(words), ..Shown::default() });
    }
    kept::settled();
    let number = |s: &Shown| s.name.parse::<u32>().is_ok();
    match of {
        Of::Terminal => None,
        Of::Page => {
            // A tab of its own name is not the one worked in.
            let tab = name.strip_prefix("the tab \"").map(|t| t.trim_end_matches(['"', '…', '.']));
            kept::newest(session_dir, |s| !number(s) && tab.is_none_or(|t| s.of.contains(t)))
        }
        Of::Screen => kept::newest(session_dir, |s| number(s) && s.of.is_empty()),
        Of::Window => {
            // "Title (Program)" here, `Program "Title"` there, and a number
            // where several are called the same.
            let name = name.rsplit_once(" #").filter(|(_, n)| n.parse::<u32>().is_ok()).map_or(name, |(name, _)| name);
            let (title, program) = name.strip_suffix(')').and_then(|n| n.rsplit_once(" (")).unwrap_or((name, name));
            let program = |s: &Shown| number(s) && s.of.strip_prefix(program).is_some_and(|rest| rest.is_empty() || rest.starts_with(" \""));
            // Its title may be another by now.
            kept::newest(session_dir, |s| program(s) && s.of.contains(title)).or_else(|| kept::newest(session_dir, program))
        }
    }
}

/// The words by which places are named in a call.
fn named(input: &Value) -> Vec<String> {
    std::iter::once(&input["close"]).chain(input["marks"].as_array().into_iter().flatten().map(|m| &m["at"])).filter_map(Value::as_str).filter(|at| !at.trim_start().starts_with('[')).map(str::to_string).collect()
}

/// How far below its place in the agent's own picture something is in the
/// film's: over a page stands its address.
fn lower(part: &Part, shown: &Shown) -> f32 {
    if matches!(part.of, Of::Page) { page::bar(shown.seen.0 as f32) } else { 0.0 }
}

/// How a chapter is to be shown, as it was asked for.
fn looks(input: &Value, session_dir: &Path, on: &On) -> Result<Step, String> {
    let there = |key: &str| !input[key].is_null() && input[key] != json!([]) && input[key] != json!("");
    if !there("close") && !there("marks") {
        return Ok(Step::default());
    }
    let [one] = &on.parts[..] else { return looks_at_several(input, session_dir, on) };
    let words = named(input);
    let (shown, name) = (seen(session_dir, one, &words), &one.name);
    if shown.is_none() && !words.is_empty() {
        return Err(format!("You were shown no picture of {name} yet, so it is not known what stands where: take one of the whole of it, then name the place again."));
    }
    let no = |why: String| format!("{}.", why.trim_end_matches('.'));
    let close = there("close").then(|| mark::place(&input["close"], shown.as_ref())).transpose().map_err(|why| no(why.replace("at is", "close is")))?;
    let marks = if there("marks") { mark::marks(input, shown.as_ref(), (1.0, 1.0)).map_err(no)? } else { Vec::new() };
    if marks.iter().any(|m| m.kind == meccha_pixels::mark::Kind::Cover) {
        return Err(no("A mark covers nothing for good in a film: cover is a call of its own, once the film is there".into()));
    }
    let down = shown.as_ref().map_or(0.0, |s| lower(one, s));
    let marks = marks.into_iter().map(|m| Mark { at: Place::new(m.at.x, m.at.y + down, m.at.w, m.at.h), ..m }).collect();
    let seen = shown.map(|s| s.seen).filter(|s| s.0 > 0 && s.1 > 0).map(|(w, h)| (w, h + down.round() as u32));
    Ok(Step { close: close.map(|[x, y, w, h]| Place::new(x, y + down, w, h)), marks, snug: mark::by_name(&input["close"]), seen, ..Step::default() })
}

/// The same where several are shown side by side: a place is said by the words
/// on it, and it is where they stand in the first of them that has them.
fn looks_at_several(input: &Value, session_dir: &Path, on: &On) -> Result<Step, String> {
    let lies = lock(&on.lies).clone();
    let words = named(input);
    let parts: Vec<(Shown, Place, f32)> = on.parts.iter().zip(&lies.places).filter(|(_, at)| at.w > 0.0).filter_map(|(part, at)| seen(session_dir, part, &words).map(|shown| (lower(part, &shown), shown)).map(|(down, shown)| (shown, *at, down))).collect();
    if parts.is_empty() {
        return Err(format!("You were shown no picture of {} yet, so it is not known what stands where: take one of the whole of each, then name the place again.", on.name));
    }
    fn find<T>(at: &Value, parts: &[(Shown, Place, f32)], read: impl Fn(&Shown) -> Result<T, String>, put: impl Fn(T, &dyn Fn(Place) -> Place) -> T) -> Result<T, String> {
        if !mark::by_name(at) {
            return Err("Several are shown, and numbers do not tell in which of them: say the words on the thing, or show that one alone.".into());
        }
        let mut first = None;
        for (shown, lies, down) in parts {
            let (w, h) = (shown.seen.0.max(1) as f32, shown.seen.1.max(1) as f32 + down);
            match read(shown) {
                Ok(_) if ((w / h) / (lies.w / lies.h) - 1.0).abs() > 0.03 => {
                    first.get_or_insert("the picture of it is from when it had another shape: look at it once more".to_string());
                }
                Ok(found) => return Ok(put(found, &|p: Place| Place::new(lies.x + p.x * lies.w / w, lies.y + (p.y + down) * lies.h / h, p.w * lies.w / w, p.h * lies.h / h))),
                Err(why) => {
                    first.get_or_insert(why);
                }
            }
        }
        Err(format!("{}.", first.unwrap_or_default().trim_end_matches('.')))
    }
    let close = match &input["close"] {
        none if none.is_null() || *none == json!("") || *none == json!([]) => None,
        at => Some(find(at, &parts, |shown| mark::place(at, Some(shown)).map(|[x, y, w, h]| Place::new(x, y, w, h)), |p, put| put(p))?),
    };
    let given = match &input["marks"] {
        Value::Array(all) => all.clone(),
        one @ Value::Object(_) => vec![one.clone()],
        Value::String(all) => serde_json::from_str(all).map_err(|e| format!("marks cannot be read: {e}."))?,
        _ => Vec::new(),
    };
    let (mut marks, mut counted) = (Vec::new(), 0);
    for mut one in given {
        // Numbers count over all of them.
        if one["do"] == json!("number") && one["text"].as_str().is_none_or(str::is_empty) {
            counted += 1;
            one["text"] = json!(counted.to_string());
        }
        let at = one["at"].clone();
        let asked = json!({"marks": [one]});
        marks.extend(find(&at, &parts, |shown| mark::marks(&asked, Some(shown), (1.0, 1.0)), |all: Vec<Mark>, put| all.into_iter().map(|m| Mark { at: put(m.at), ..m }).collect())?);
    }
    if marks.iter().any(|m| m.kind == meccha_pixels::mark::Kind::Cover) {
        return Err("A mark covers nothing for good in a film: cover is a call of its own, once the film is there.".into());
    }
    let one = close.and_then(|at| parts.iter().map(|(_, lies, _)| *lies).find(|lies| lies.within(&at).w > 0.0 && lies.within(&at).h > 0.0));
    Ok(Step { snug: close.is_some(), close, one, marks, seen: Some(lies.size), ..Step::default() })
}

/// A title, a sentence and seconds.
type Words = (String, Option<String>, Option<f64>);

/// The words of a chapter, and how long it is to be seen: a sentence alone
/// names it as well.
fn words(input: &Value) -> Option<Words> {
    let (title, say) = (text(input, "title"), text(input, "say"));
    let name = title.map(str::to_string).or_else(|| Some(super::truncate_text(say?, 60)))?;
    // Small models send numbers as text.
    let seconds = input["seconds"].as_f64().or_else(|| input["seconds"].as_str()?.trim().parse().ok()).filter(|s| s.is_finite() && *s > 0.0);
    Some((name, say.map(str::to_string), seconds))
}

/// All that is to be shown, each found by what it was called. `within`: the
/// size of the film.
async fn sources(ctx: &ToolContext, of: &[String], within: (u32, u32)) -> Result<Vec<(Part, watch::Opens)>, String> {
    let mut all: Vec<(Part, watch::Opens)> = Vec::new();
    for one in of {
        let (part, opens) = source(ctx, one, within).await?;
        // Two names of one thing.
        if !all.iter().any(|(had, _)| had.which == part.which) {
            let opens = Heeded::of(&ctx.session_id, &part.name, opens);
            all.push((part, opens));
        }
    }
    Ok(all)
}

/// A tab of the agent's browser by words of its title or its address.
fn tab(ctx: &ToolContext, of: &str) -> Option<(Part, watch::Opens)> {
    let (inst, _, _) = super::browser::at_hand(&ctx.session_id)?;
    let (all, wanted) = (inst.registry().snapshot_in_order(), of.trim().to_lowercase());
    let fits = |exact: bool| all.iter().filter(|t| t.is_page()).filter(|t| if exact { t.title.to_lowercase() == wanted } else { t.title.to_lowercase().contains(&wanted) || t.url.to_lowercase().contains(&wanted) }).collect::<Vec<_>>();
    let hits = Some(fits(true)).filter(|hits| !hits.is_empty()).unwrap_or_else(|| fits(false));
    let found = *hits.first()?;
    let named = |t: &crate::browser::TargetInfo| format!("the tab \"{}\"", super::truncate_text(if t.title.is_empty() { &t.url } else { &t.title }, 60));
    let part = Part { name: named(found), of: Of::Page, window: None, which: format!("tab {}", found.target_id), sits: watch::Sits::default(), others: hits[1..].iter().map(|t| format!("{} ({})", named(t), t.url)).collect(), note: String::new(), stands: None };
    let (id, at) = (found.target_id.clone(), inst.clone());
    Some((part, page::opens(inst, move || at.registry().get(&id).map(|_| id.clone()))))
}

/// A terminal of Meccha's own or a command it runs in the background: by its
/// id or by what runs in it. `loose`: a part of that is enough.
fn own(ctx: &ToolContext, of: &str, within: (u32, u32), loose: bool) -> Option<(Part, watch::Opens)> {
    let asked = of.trim().to_lowercase();
    let fits = |id: &str, command: &str| if loose { command.to_lowercase().contains(&asked) } else { id.to_lowercase() == asked || command.trim().to_lowercase() == asked };
    let line = |command: &str| super::truncate_text(&crate::security::redacted(command.lines().next().unwrap_or_default().to_string()), 60);
    let drawn = |name: String, which: String, (opens, stands): (watch::Opens, console::Stands)| {
        (Part { name, of: Of::Terminal, window: None, which, sits: watch::Sits::default(), others: Vec::new(), note: String::new(), stands: Some(stands) }, opens)
    };
    let here = terminal::of_chat(&ctx.session_id);
    if !here.is_empty() && !loose && matches!(asked.trim_start_matches("the ").trim_start_matches("your ").trim_start_matches("my ").trim_start_matches("own "), "terminal" | "console") {
        return Some(drawn("Meccha's terminal".into(), "terminal".into(), console::terminal(&ctx.session_id, None, within)));
    }
    if let Some((id, command)) = here.iter().find(|(id, command)| fits(id, command)) {
        return Some(drawn(format!("the terminal {id} ({})", line(command)), format!("terminal {id}"), console::terminal(&ctx.session_id, Some(id.clone()), within)));
    }
    let mut tasks: Vec<super::BackgroundTask> = lock(&ctx.state.background).values().filter(|t| fits(&t.id, &t.command)).cloned().collect();
    tasks.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    let task = tasks.pop()?;
    Some(drawn(format!("the command {} ({})", task.id, line(&task.command)), format!("command {}", task.id), console::command(task, within)))
}

/// What else can be filmed than the windows there are.
fn also(ctx: &ToolContext) -> String {
    let mut all: Vec<String> = Vec::new();
    if super::browser::at_hand(&ctx.session_id).is_some() {
        all.push("\"browser\" for the page you work in, a tab by its title".into());
    }
    let here = terminal::of_chat(&ctx.session_id);
    if !here.is_empty() {
        all.push(format!("\"terminal\" for your own ({})", here.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>().join(", ")));
    }
    let mut tasks: Vec<String> = lock(&ctx.state.background).keys().cloned().collect();
    tasks.sort();
    if !tasks.is_empty() {
        all.push(format!("your background commands ({})", tasks.join(", ")));
    }
    if super::computer::pick(&json!({})).is_ok_and(|on| on != meccha_desk::Backend::Wayland) {
        all.push("\"screen\"".into());
    }
    match all.pop() {
        None => String::new(),
        Some(last) if all.is_empty() => format!(" There is also {last}."),
        Some(last) => format!(" There is also {}, and {last}.", all.join(", ")),
    }
}

/// What is filmed, by its name for the person.
async fn source(ctx: &ToolContext, of: &str, within: (u32, u32)) -> Result<(Part, watch::Opens), String> {
    let plain = of.to_lowercase();
    let plain = plain.trim_start_matches("the ").trim_start_matches("your ").trim_start_matches("my ");
    // A command may be called like one of these.
    let reserved = matches!(watch::source(of), Source::Screen(_) | Source::Camera);
    if let Some(own) = (!reserved).then(|| own(ctx, of, within, false)).flatten() {
        return Ok(own);
    }
    if matches!(plain, "browser" | "page" | "tab" | "browser's page" | "web page") {
        let Some((inst, _, tab)) = super::browser::at_hand(&ctx.session_id) else {
            return Err("You have no page open in the browser: open it first.".into());
        };
        let session = ctx.session_id.clone();
        // It goes along to another tab, and stays with the last one meanwhile.
        let last = Mutex::new(tab);
        let tab = move || {
            let mut last = lock(&last);
            if let Some((_, _, now)) = super::browser::at_hand(&session) {
                *last = now;
            }
            Some(last.clone())
        };
        // Its pointer is in the browser's own pictures.
        let part = Part { name: "the browser's page".into(), of: Of::Page, window: None, which: format!("browser {:p}", Arc::as_ptr(&inst)), sits: watch::Sits::default(), others: Vec::new(), note: String::new(), stands: None };
        return Ok((part, page::opens(inst, tab)));
    }
    let source = match watch::source(of) {
        Source::Camera => return Err("The camera is not recorded: its pictures are never kept.".into()),
        Source::Screen(name) => Source::Screen(name),
        _ => Source::Window(of.to_string()),
    };
    match watch::window_or_screen(&source, None, None).await {
        Ok(watch::Found { name, opens, sits, window, others, note }) => {
            let what = if window.is_some() { Of::Window } else { Of::Screen };
            let which = window.map_or_else(|| name.clone(), |id| format!("window {id}"));
            Ok((Part { name, of: what, window, which, sits, others, note, stands: None }, opens))
        }
        // A tab that is not in front has no window of its name.
        Err(why) => {
            let found = if matches!(source, Source::Window(_)) { tab(ctx, of).or_else(|| own(ctx, of, within, true)) } else { None };
            found.ok_or_else(|| format!("{}{}", if why.ends_with('.') { why } else { format!("{why}.") }, also(ctx)))
        }
    }
}

/// Set when the call is dropped (Esc) while the film begins.
struct Halt(Arc<AtomicBool>);

impl Drop for Halt {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

async fn begin(ctx: &ToolContext, input: &Value) -> Result<String, String> {
    if let Some(one) = mine(&ctx.session_id) {
        return Err(format!("You are recording {} into {} already: show puts something else into it, end finishes it.", one.name(), one.shown));
    }
    let to = file(input).ok_or("to is missing: the .mp4 file to make.")?;
    let (path, room) = (resolve_user_path(&to, &ctx.cwd), watch::room().await);
    let found = sources(ctx, &wanted(input), room).await?;
    // What the person listens to is heard with it: that is theirs to say.
    let note = if hears(input) { super::listen::may_hear(ctx, &path).await? } else { None };
    let said = begin_with(ctx, input, found, path, room).await?;
    Ok(note.map_or(said.clone(), |note| format!("{said} The person said with their yes: {note}")))
}

/// Whether what the computer plays is to be in it. Small models say it as text.
fn hears(input: &Value) -> bool {
    input["sound"] == json!(true) || input["sound"].as_str().is_some_and(|s| s.trim().eq_ignore_ascii_case("true"))
}

async fn begin_with(ctx: &ToolContext, input: &Value, found: Vec<(Part, watch::Opens)>, path: PathBuf, room: (u32, u32)) -> Result<String, String> {
    let (on, opens) = On::new(found, None)?;
    let (name, others) = (on.name.clone(), on.parts.iter().flat_map(|p| p.others.clone()).collect::<Vec<_>>());
    let note: String = on.parts.iter().map(|p| p.note.as_str()).collect();
    let shown = super::fs_tools::rel_display(&ctx.cwd, &path);
    let still = (input["real_time"] != json!(true)).then_some(STILL);
    let captions = input["captions"] == json!(true);
    let words = words(input);
    if words.is_none() && (!input["close"].is_null() || !input["marks"].is_null()) {
        return Err("title is missing: what the chapter is called that is shown close or marked.".into());
    }
    let (asked, session_dir) = (input.clone(), ctx.session_dir.clone());
    let sound = hears(input).then(meccha_ears::for_a_film);
    let with = if sound.is_some() { ", with everything this computer plays" } else { "" };
    let halt = Halt(Arc::default());
    let (dropped, words, to, going) = (halt.0.clone(), words, path.clone(), Going {
        session: ctx.session_id.clone(),
        helper: ctx.depth > 0,
        on: Mutex::new(Arc::new(on)),
        path,
        shown: shown.clone(),
        goes_on: input["goes_on"] == json!(true),
        film: Mutex::new(None),
        size: OnceLock::new(),
        captions,
        voices: Mutex::default(),
        state: ctx.state.clone(),
    });
    let begun = tokio::task::spawn_blocking(move || {
        let film = Recording::begin_in(room, &to, opens, sound, still, captions)?;
        let _ = going.size.set(film.picture());
        // Known before anything else can fail or wait: a stop finds it.
        let size = film.size();
        let unheard = film.unheard().map(|why| format!(" What the computer plays cannot be heard: {}.", why.trim_end_matches('.'))).unwrap_or_default();
        *lock(&going.film) = Some(film);
        let going = Arc::new(going);
        lock(&GOING).push(going.clone());
        registry::bump();
        // Nobody has heard of it, and it shows nothing: the name is free again.
        let away = || for one in taken(|one| std::ptr::eq(one, &*going)) {
            if one.ends().is_ok() {
                let _ = std::fs::remove_file(&to);
            }
        };
        if dropped.load(Ordering::SeqCst) {
            away();
            return Err(String::new());
        }
        let first = words.map(|words| going.goes(&asked, &session_dir, None, Some(words))).transpose();
        if first.is_err() {
            away();
        }
        Ok::<_, String>((size, unheard + &first?.map(|said| format!(" {said}")).unwrap_or_default()))
    });
    let ((w, h), first) = begun.await.map_err(|e| format!("The recording could not begin: {e}."))??;
    watch::chat(format!("Recording {name} into {shown}{with}. Stop, or \"stop recording\", ends it."));
    let ends = if input["goes_on"] == json!(true) { "It goes on after your reply; end it when they are done. The person was told how to end it as well." } else { "It ends with your reply at the latest." };
    let others = if others.is_empty() { String::new() } else { format!(" The same words fit {} too.", others.join(", ")) };
    Ok(format!("Recording {name} ({w}x{h}) into {shown}{with}.{others}{note}{first} {ends}"))
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let done = match asked(input) {
            Some(Do::Begin) => begin(ctx, input).await,
            Some(Do::Cover) => cover(ctx, input).await,
            Some(what) => match mine(&ctx.session_id) {
                Some(one) if what == Do::End => return end(one).await,
                Some(one) => goes_on(ctx, one, what, input).await,
                None => Err("You are not recording anything: begin first.".into()),
            },
            None => Err("do is begin, chapter, show, end or cover.".into()),
        };
        match done {
            Ok(said) => ToolOutcome::ok(said),
            Err(why) => ToolOutcome::err(why),
        }
    })
}

/// What is not to be seen, as it was said.
fn hidden(input: &Value) -> Result<Vec<Hidden>, String> {
    let how = "hide is a list, such as [{\"from\": 3, \"until\": 8.5, \"at\": [120, 40, 300, 20]}].";
    let all = match &input["hide"] {
        Value::Array(all) => all.clone(),
        one @ Value::Object(_) => vec![one.clone()],
        _ => return Err(how.into()),
    };
    let number = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
    all.iter().map(|one| {
        let place: Option<Vec<u32>> = one["at"].as_array().and_then(|at| at.iter().map(|n| number(n).filter(|n| *n >= 0.0).map(|n| n.round() as u32)).collect());
        Some(Hidden { from: number(&one["from"])?, until: number(&one["until"])?, place: place?.try_into().ok()? })
    }).collect::<Option<Vec<Hidden>>>().filter(|all| !all.is_empty()).ok_or_else(|| how.into())
}

async fn cover(ctx: &ToolContext, input: &Value) -> Result<String, String> {
    let from = resolve_user_path(text(input, "film").ok_or("film is missing: the film to cover places in.")?, &ctx.cwd);
    let to = resolve_user_path(&file(input).ok_or("to is missing: the .mp4 file to make.")?, &ctx.cwd);
    let hide = hidden(input)?;
    let (count, film, new) = (hide.len(), from.clone(), to.clone());
    tokio::task::spawn_blocking(move || film::cover(&film, &new, &hide)).await.map_err(|e| e.to_string())??;
    ctx.state.read_files.lock().unwrap_or_else(|p| p.into_inner()).insert(to.clone());
    ctx.state.mark_edited(&to);
    let named = |path: &Path| super::fs_tools::rel_display(&ctx.cwd, path);
    Ok(format!("{} is the film with {count} {} covered. Look at those seconds with Watch: what moved may show beside the black. {} still shows all of it, so give away only the new one. Titles, captions and spoken words are as they were.", named(&to), if count == 1 { "place" } else { "places" }, named(&from)))
}

/// Where the hands of this agent are on the desktop now. Never waits: a film
/// that is busy goes without it.
pub(crate) fn pointer(session: &str, window: u64, x: i32, y: i32, pressed: bool) {
    let Some(one) = mine(session) else { return };
    let on = lock(&one.on).clone();
    let in_it: Vec<(usize, &Part)> = on.parts.iter().enumerate().filter(|(_, p)| p.of == Of::Screen || p.window == Some(window)).collect();
    if in_it.is_empty() {
        return on.elsewhere(session, "another window");
    }
    // Of several screens the one it is on.
    let Some((n, size, (mut x, mut y))) = in_it.iter().find_map(|(n, part)| {
        let (from, size) = (*lock(&part.sits))?;
        Some((*n, size, in_picture((x, y), [from.x, from.y, from.w, from.h], size)?))
    }) else { return };
    if on.parts.len() > 1 {
        let Some(at) = lock(&on.lies).places.get(n).copied().filter(|at| at.w > 0.0) else { return };
        let put = |v: i32, from: f32, side: f32, all: u32| (from + v as f32 * side / all.max(1) as f32).round() as i32;
        (x, y) = (put(x, at.x, at.w, size.0), put(y, at.y, at.h, size.1));
    }
    let Ok(film) = one.film.try_lock() else { return };
    if let Some(film) = &*film {
        film.pointer(x, y, pressed);
    }
}

/// The agent is about to do something in its browser, whose pointer is in the
/// pictures already.
pub(crate) fn acts(session: &str) {
    let Some(one) = mine(session) else { return };
    let on = lock(&one.on).clone();
    if !on.parts.iter().any(|p| p.of == Of::Page) {
        let screen = on.parts.iter().any(|p| p.of == Of::Screen);
        return on.elsewhere(session, if screen { "the browser's page, which is in it only where its window lies on top" } else { "the browser's page" });
    }
    one.acts();
}

/// The agent is about to type into one of its terminals.
pub(crate) fn types(session: &str, id: &str) {
    let Some(one) = mine(session) else { return };
    let on = lock(&one.on).clone();
    if !on.parts.iter().any(|p| p.which == "terminal" || p.which.strip_prefix("terminal ") == Some(id)) {
        return on.elsewhere(session, "a terminal of your own, which has no window");
    }
    one.acts();
}

/// A place of the desktop in the picture of a part of it. On a fine screen a
/// picture may have more points than the desktop counts.
fn in_picture((x, y): (i32, i32), [left, top, w, h]: [i32; 4], size: (u32, u32)) -> Option<(i32, i32)> {
    let inside = (left..left + w).contains(&x) && (top..top + h).contains(&y);
    let at = |v: i32, all: i32, points: u32| (f64::from(v) * f64::from(points) / f64::from(all)).round() as i32;
    inside.then(|| (at(x - left, w, size.0), at(y - top, h, size.1)))
}

/// The finished film, and a sheet of what is to be seen in it.
async fn end(one: Arc<Going>) -> ToolOutcome {
    // Taken out here: a stop at the same moment finds nothing to end.
    let Some(one) = taken(|o| std::ptr::eq(o, &*one)).pop() else { return ToolOutcome::err("The recording has ended already.") };
    let (name, shown) = (one.name(), one.shown.clone());
    let ended = tokio::task::spawn_blocking(move || one.ends().map(|(said, done)| (said, film::sheet(&done)))).await;
    let (mut output, sheet) = match ended {
        Ok(Ok(ended)) => ended,
        Ok(Err(why)) => return ToolOutcome::err(why),
        Err(why) => return ToolOutcome::err(why.to_string()),
    };
    watch::chat(format!("The recording of {name} has ended."));
    let image = sheet.ok().and_then(|png| super::paint::attach(png, shown));
    if image.is_some() {
        output.push_str("\nAttached: how it begins and every chapter, with the seconds. Is that what the person asked to see, from the first picture on, and nothing else in the way?");
    }
    ToolOutcome { output, is_error: false, image }
}

async fn goes_on(ctx: &ToolContext, one: Arc<Going>, what: Do, input: &Value) -> Result<String, String> {
    // Something to say or a title is a chapter, whatever it was called.
    let words = words(input);
    if what == Do::Chapter && words.is_none() {
        return Err("title is missing: what the chapter is called, or say, what is spoken.".into());
    }
    let names = wanted(input);
    if words.is_none() && names.is_empty() && input["close"].is_null() && input["marks"].is_null() {
        return Err("of is missing: what the film is to show from now on, or close or marks.".into());
    }
    let as_before = |why: String| if mine(&one.session).is_some() { format!("{why} Nothing changed: the film goes on with {}.", one.name()) } else { why };
    let found = if names.is_empty() { None } else { Some(sources(ctx, &names, one.size.get().copied().unwrap_or((1920, 1080))).await.map_err(as_before)?) };
    let (asked, session_dir, goes) = (input.clone(), ctx.session_dir.clone(), one.clone());
    tokio::task::spawn_blocking(move || goes.goes(&asked, &session_dir, found, words)).await.map_err(|e| e.to_string())?.map_err(as_before)
}

// ── Ends nobody asked for ───────────────────────────────────────────────

/// The agent's reply is over, and with it what was recorded for it.
pub(crate) async fn reply_over(session: &str) {
    all_end(taken(|one| one.session == session && !one.goes_on), " with the reply").await;
}

/// The chat is closed: nothing goes on without it.
pub(crate) async fn chat_over(session: &str) {
    all_end(taken(|one| one.session == session), " with the chat").await;
}

async fn all_end(all: Vec<Arc<Going>>, why: &'static str) {
    if !all.is_empty() {
        let _ = tokio::task::spawn_blocking(move || all.iter().for_each(|one| drop(one.ends_by_itself(why)))).await;
    }
}

/// The agent is gone. Its film is finished beside whatever else happens.
pub(crate) fn leave(session: &str) {
    let all = taken(|one| one.session == session);
    if !all.is_empty() {
        let _ = std::thread::Builder::new().name("record-ends".into()).spawn(move || all.iter().for_each(|one| drop(one.ends_by_itself(""))));
    }
}

/// The person's stop, for the helpers too.
pub(crate) fn stop(session: &str) {
    let all = taken(|one| one.session == session || one.helper);
    if all.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new().name("record-ends".into()).spawn(move || for one in all {
        let said = one.ends_by_itself("");
        registry::post_notice(&one.session, format!("<monitor-event id=\"recording\">\nThe person ended the recording. {said}\n</monitor-event>"));
    });
}

/// The person's own message, before any model reads it.
pub(crate) fn heed(session: &str, said: &str) {
    let said = said.trim().trim_end_matches(['.', '!']).to_lowercase();
    if matches!(said.as_str(), "stop" | "stop it" | "stop recording" | "stop the recording" | "end the recording" | "stop filming" | "recording off") {
        stop(session);
    }
}

/// Meccha ends. What takes longer can be played up to here all the same.
pub(crate) fn close_all() {
    let all = taken(|_| true);
    if all.is_empty() {
        return;
    }
    let (over, wait) = std::sync::mpsc::channel();
    for one in all {
        let over = over.clone();
        let _ = std::thread::Builder::new().name("record-ends".into()).spawn(move || {
            let _ = one.ends();
            let _ = over.send(());
        });
    }
    drop(over);
    let until = std::time::Instant::now() + AT_THE_END;
    while wait.recv_timeout(until.saturating_duration_since(std::time::Instant::now())).is_ok() {}
}

/// What the footer of the terminal shows as long as it lasts.
pub(crate) fn sign() -> Option<String> {
    lock(&GOING).last().map(|one| format!("recording {}", one.name()))
}

/// For `state` of docs/LIVE.md.
pub(crate) fn now_here(session: &str) -> Vec<Value> {
    lock(&GOING).iter().filter(|one| one.session == session || one.helper).map(|one| json!({"name": one.name(), "to": one.path.display().to_string(), "goes_on": one.goes_on})).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};
    use meccha_watch::record::{heard::Sound, Chapter, Unseen};

    /// A bar that moves, so that something changes all the time.
    struct Bar(u32);

    impl Views for Bar {
        fn next(&mut self) -> Look {
            std::thread::sleep(Duration::from_millis(50));
            self.0 = (self.0 + 9) % 280;
            let at = self.0;
            Look::New(Instant::now(), RgbImage::from_fn(320, 200, |x, _| if (at..at + 40).contains(&x) { Rgb([200, 30, 30]) } else { Rgb([240, 240, 240]) }))
        }
    }

    fn bar() -> watch::Opens {
        Box::new(|| Ok(Box::new(Bar(0)) as Box<dyn Views>))
    }

    fn part(name: &str, of: Of, window: Option<u64>) -> Part {
        Part { name: name.into(), of, window, which: format!("{name} {window:?}"), sits: watch::Sits::default(), others: Vec::new(), note: String::new(), stands: None }
    }

    fn a_bar() -> Vec<(Part, watch::Opens)> {
        vec![(part("a bar", Of::Window, Some(1)), bar())]
    }

    fn on(of: Of, name: &str) -> On {
        On::new(vec![(part(name, of, None), bar())], None).unwrap().0
    }

    fn at(dir: &Path, session: &str) -> ToolContext {
        let mut ctx = crate::tools::tests::test_context(dir);
        ctx.session_id = session.into();
        ctx
    }

    /// Whether a film can be made here: only there is it tried.
    fn can() -> bool {
        let there = std::process::Command::new("ffmpeg").arg("-version").output().is_ok();
        assert!(there || std::env::var_os("MECCHA_HAS_FFMPEG").is_none());
        there
    }

    #[test]
    fn a_call_asks_for_the_file_it_makes_and_for_nothing_else() {
        let makes = |input: Value| match access(&input) {
            registry::Access::Makes { file, .. } => Some(file),
            _ => None,
        };
        assert_eq!(makes(json!({"do": "begin", "of": "Notes", "to": "films/a.mp4"})).as_deref(), Some("films/a.mp4"));
        assert_eq!(makes(json!({"of": "Notes", "to": "tour"})).as_deref(), Some("tour.mp4"));
        assert_eq!(makes(json!({"do": "chapter", "title": "One", "to": "x"})), None);
        assert_eq!((asked(&json!({"say": "Now we save."})), asked(&json!({"do": "stop"})), asked(&json!({}))), (Some(Do::Chapter), Some(Do::End), None));
        // What is shown can be changed without a chapter, and be several things.
        let show = json!({"of": ["Notes", " browser ", "Notes"]});
        assert_eq!((asked(&show), wanted(&show), label(&show)), (Some(Do::Show), vec!["Notes".to_string(), "browser".into()], "Notes and browser".into()));
        assert_eq!((wanted(&json!({"of": "[\"Notes\", \"screen\"]"})).len(), wanted(&json!({"of": "Notes [draft]"})), makes(show)), (2, vec!["Notes [draft]".to_string()], None));
    }

    // Two programs were looked at, and the browser: a word means the control in
    // what is filmed.
    #[test]
    fn a_place_is_the_one_in_the_newest_picture_of_what_is_filmed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("one.jsonl"), "").unwrap();
        let chat = dir.path().join("one.files");
        let keep = |name: &str, of: &str, at: [i32; 4]| {
            let picture = meccha_desk::picture::Picture { w: 40, h: 30, rgb: vec![at[0] as u8; 40 * 30 * 3] };
            kept::keep(&chat, kept::Source::Pixels(picture), Shown { name: name.into(), seen: (400, 300), of: of.into(), words: vec![("Save".into(), at)], ..Shown::default() });
        };
        keep("1", "Writer \"Letter\"", [1, 1, 50, 20]);
        keep("2", "Writer \"Letter\"", [2, 2, 50, 20]);
        keep("3", "Writer \"Other\"", [3, 3, 50, 20]);
        keep("4", "Writers \"Letter\"", [4, 4, 50, 20]);
        keep("shots/5.png", "https://a.example \"Shop\"", [5, 5, 50, 20]);
        let input = json!({"close": "save", "marks": [{"do": "circle", "at": "Save", "text": "Here"}]});
        for (of, name, x) in [(Of::Window, "Letter (Writer)", 2.0), (Of::Window, "New title (Writer)", 3.0), (Of::Window, "Letter (Writer) #2", 2.0), (Of::Page, "the browser's page", 5.0)] {
            let step = looks(&input, &chat, &on(of, name)).unwrap();
            // Over a page stands its address, and all is that much lower.
            let down = if matches!(of, Of::Page) { page::bar(400.0) } else { 0.0 };
            let at = Place::new(x, x + down, 50.0, 20.0);
            assert_eq!((step.close, step.marks[0].at, step.seen), (Some(at), at, Some((400, 300 + down.round() as u32))), "{name}");
        }
        // Of the screen there is none: words are not found, numbers are.
        assert!(looks(&input, &chat, &on(Of::Screen, "the screen")).unwrap_err().contains("no picture of the screen"));
        assert_eq!(looks(&json!({"close": [1, 2, 30, 40]}), &chat, &on(Of::Screen, "the screen")).unwrap().close, Some(Place::new(1.0, 2.0, 30.0, 40.0)));
        assert!(looks(&json!({"marks": [{"do": "cover", "at": [1, 2, 3, 4]}]}), &chat, &on(Of::Page, "")).unwrap_err().contains("a call of its own"));
        assert_eq!(looks(&json!({"title": "One"}), &chat, &on(Of::Page, "")).unwrap().close, None);
        // Side by side a word is where it stands in the first that has it, and
        // a number does not say in which.
        let both = On::new(vec![(part("Letter (Writer)", Of::Window, Some(1)), bar()), (part("the browser's page", Of::Page, None), bar())], None).unwrap().0;
        *lock(&both.lies) = Lies { size: (412, 150), places: vec![Place::new(0.0, 0.0, 200.0, 150.0), Place::new(212.0, 0.0, 200.0, 150.0 + page::bar(200.0))], times: 0.5 };
        let step = looks(&input, &chat, &both).unwrap();
        assert_eq!((step.close, step.marks[0].at, step.seen), (Some(Place::new(1.0, 1.0, 25.0, 10.0)), Place::new(1.0, 1.0, 25.0, 10.0), Some((412, 150))));
        assert_eq!(step.one, Some(Place::new(0.0, 0.0, 200.0, 150.0)));
        lock(&both.lies).places[0] = Place::default();
        let other = looks(&input, &chat, &both).unwrap();
        let close = other.close.unwrap();
        for (is, should) in [(close.x, 214.5), (close.y, 2.5 + page::bar(200.0)), (close.w, 25.0), (close.h, 10.0)] {
            assert!((is - should).abs() < 0.01, "{close:?}");
        }
        assert_eq!(other.one, Some(Place::new(212.0, 0.0, 200.0, 150.0 + page::bar(200.0))));
        assert!(looks(&json!({"close": [1, 2, 30, 40]}), &chat, &both).unwrap_err().contains("in which of them"));
    }

    // A terminal of Meccha's own has no window. It is filmed by the name it
    // has here, and what it shows is found by its words.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_terminal_and_a_command_in_the_background_are_filmed_without_a_window() {
        let dir = tempfile::tempdir().unwrap();
        let session = "record-terminal";
        let ctx = at(dir.path(), session);
        assert!(own(&ctx, "terminal", (1280, 720), false).is_none());
        let started = terminal::run(&ctx, &json!({"action": "start", "command": if cfg!(windows) { "echo tests: 12 passed" } else { "echo 'tests: 12 passed'; sleep 30" }, "rows": 20, "cols": 80, "wait_for": "passed"})).await;
        assert!(!started.is_error, "{}", started.output);
        let id = terminal::of_chat(session)[0].0.clone();
        for of in ["terminal", "your terminal", &id] {
            let (part, opens) = own(&ctx, of, (1280, 720), false).unwrap();
            let on = On::new(vec![(part, opens)], None).unwrap();
            let looking = Looking::at(on.1).unwrap();
            let size = looking.size();
            assert!(size.0 <= 1280 && size.1 <= 720 && (size.0 > 1100 || size.1 > 640), "{size:?}");
            let step = looks(&json!({"close": "12 passed"}), dir.path(), &on.0).unwrap();
            let place = step.close.unwrap();
            assert!(step.seen == Some(size) && (place.w / size.0 as f32 - 9.0 / 80.0).abs() < 0.01 && place.y < size.1 as f32 / 4.0, "{of}: {place:?} in {size:?}");
            assert!(looks(&json!({"close": "99 passed"}), dir.path(), &on.0).unwrap_err().contains("12 passed"), "what there is is told");
        }
        assert!(also(&ctx).contains(&id) && own(&ctx, "tests: 12", (1280, 720), true).is_some());
        terminal::stop(&id);
        assert!(own(&ctx, "terminal", (1280, 720), false).is_none());
        // Of a command what it has put out, and by which words it was begun.
        let log = dir.path().join("out.log");
        std::fs::write(&log, "building\nready on 8080\n").unwrap();
        let task = crate::tools::BackgroundTask {
            id: "bash_9".into(), command: "serve --all".into(), description: String::new(), output_path: log, child: Arc::default(), status: Arc::new(Mutex::new("running".into())),
            started_at: String::new(), read_offset: Arc::default(), going: Arc::default(),
        };
        lock(&ctx.state.background).insert(task.id.clone(), task);
        for (of, loose) in [("bash_9", false), ("serve", true)] {
            let (part, opens) = own(&ctx, of, (1280, 720), loose).unwrap();
            assert_eq!(part.name, "the command bash_9 (serve --all)");
            let _looking = Looking::at(opens).unwrap();
            let words = lock(part.stands.as_ref().unwrap()).words(&[]);
            assert_eq!(words.iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["$ serve --all", "building", "ready on 8080"]);
        }
    }

    #[test]
    fn the_pointer_is_where_the_picture_shows_it() {
        assert_eq!(in_picture((160, 120), [150, 90, 980, 620], (980, 620)), Some((10, 30)));
        assert_eq!(in_picture((160, 120), [150, 90, 980, 620], (1960, 1240)), Some((20, 60)));
        assert_eq!((in_picture((149, 120), [150, 90, 980, 620], (980, 620)), in_picture((1130, 120), [150, 90, 980, 620], (980, 620))), (None, None));
    }

    #[test]
    fn what_is_to_be_covered_is_read_whole_or_not_at_all() {
        let one = hidden(&json!({"hide": [{"from": 1, "until": "2.5", "at": [10, 20, 30, 40]}]})).unwrap();
        assert_eq!(one, [Hidden { from: 1.0, until: 2.5, place: [10, 20, 30, 40] }]);
        // One that is not understood must not be passed over in silence.
        for bad in [json!([]), json!([{"from": 1, "until": 2, "at": [10, 20, 30, 40]}, {"from": 3, "until": 4}]), json!([{"from": 1, "until": 2, "at": [-1, 0, 5, 5]}])] {
            assert!(hidden(&json!({"hide": bad})).is_err());
        }
        let access = access(&json!({"do": "cover", "film": "a.mp4", "to": "b.mp4"}));
        assert!(matches!(access, registry::Access::Makes { file, from } if file == "b.mp4" && from == ["a.mp4"]));
    }

    #[test]
    fn a_finished_film_tells_what_is_not_in_it() {
        let done = Done {
            path: "a.mp4".into(), seconds: 62.4, size: (980, 620), chapters: vec![Chapter { at: 0.0, title: "Open it".into() }, Chapter { at: 31.2, title: "Save".into() }],
            left_out: 40.0, held: 0.2, unseen: vec![Unseen { at: 12.0, seconds: 3.0, why: "its window is minimised".into() }], outside: vec![44.0], over: None, pace: 12.0, in_browsers: true, sound: None,
        };
        let said = told("a.mp4", &done, &["Ada".into(), "this computer's own voice".into()]);
        for part in ["a.mp4: 1:02, 980x620", "0:00 Open it; 0:31 Save", "40 s in which nothing changed", "At 0:12 there are 3 s missing: its window is minimised", "At 0:44 something was pressed beside", "Spoken by Ada and this computer's own voice."] {
            assert!(said.contains(part), "{part} in {said}");
        }
        assert!(!said.contains("last picture stands") && !said.contains("Browsers do not") && !said.contains("computer played"));
        for (seconds, why, is) in [(3.2, None, "What the computer played is in it, 3 s of sound.\n"), (0.0, Some("no sound server is running."), "Nothing that the computer played is in it. Of the computer's sound something may be missing: no sound server is running.\n")] {
            let said = told("a.mp4", &Done { sound: Some(Sound { seconds, why: why.map(str::to_string) }), ..done.clone() }, &[]);
            assert!(said.contains(is), "{said}");
        }
    }

    #[tokio::test]
    async fn the_camera_is_never_recorded_and_a_page_must_be_open() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = at(dir.path(), "record-none");
        for (of, why) in [("camera", "never kept"), ("the browser", "open it first")] {
            let out = run(&ctx, &json!({"do": "begin", "of": of, "to": "a.mp4"})).await;
            assert!(out.is_error && out.output.contains(why), "{}", out.output);
        }
        let out = run(&ctx, &json!({"do": "end"})).await;
        assert!(out.is_error && out.output.contains("not recording"));
        if can() {
            // A first chapter that cannot be shown leaves nothing behind.
            let (path, input) = (dir.path().join("a.mp4"), json!({"title": "One", "close": [5000, 5000, 10, 10]}));
            let why = begin_with(&ctx, &input, a_bar(), path, (0, 0)).await.unwrap_err();
            assert!(why.contains("not in the picture") && mine("record-none").is_none(), "{why}");
        }
        assert!(!dir.path().join("a.mp4").exists());
    }

    // What the computer plays is taken only where it is asked for, and then
    // the person is asked first. Here nobody is there to say yes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_computers_sound_is_in_a_film_only_when_asked_for_and_allowed() {
        for (input, yes) in [(json!({}), false), (json!({"sound": false}), false), (json!({"sound": true}), true), (json!({"sound": "true"}), true)] {
            assert_eq!(hears(&input), yes, "{input}");
        }
        assert!(tool_def().description.contains("everything this computer plays"));
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = at(dir.path(), "record-sound");
        ctx.interactive = false;
        ctx.permissions = Arc::new(crate::permissions::PermissionEngine::new(dir.path().to_path_buf(), vec![], crate::config::PermissionMode::Default, false, &Default::default(), &[], &[]));
        let why = super::super::listen::may_hear(&ctx, &dir.path().join("a.mp4")).await.unwrap_err();
        assert!(!why.is_empty() && mine("record-sound").is_none());
        // A terminal is there to be filmed, and still nothing begins.
        if can() {
            let started = terminal::run(&ctx, &json!({"action": "start", "command": if cfg!(windows) { "echo ready" } else { "echo ready; sleep 30" }, "wait_for": "ready"})).await;
            assert!(!started.is_error, "{}", started.output);
            let out = run(&ctx, &json!({"do": "begin", "of": "terminal", "to": "a.mp4", "sound": true})).await;
            assert!(out.is_error && out.output.contains(&why) && !dir.path().join("a.mp4").exists(), "{}", out.output);
            terminal::stop(&terminal::of_chat("record-sound")[0].0.clone());
        }
    }

    // A program of the system plays a pitch while a film is made: the whole
    // way, where a made-up loudspeaker is (.github/workflows/ears.yml).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_film_with_sound_has_what_a_program_plays() {
        if std::env::var_os("MECCHA_EARS_TEST").is_none() || !cfg!(target_os = "linux") || !can() {
            return println!("not run: no loudspeaker to hear here");
        }
        let dir = tempfile::tempdir().unwrap();
        let ctx = at(dir.path(), "record-heard");
        let tone = dir.path().join("tone.wav");
        let made = std::process::Command::new("ffmpeg").args(["-v", "error", "-f", "lavfi", "-i", "sine=frequency=800:duration=2"]).arg(&tone).status().unwrap();
        assert!(made.success());
        for (name, sound) in [("with.mp4", true), ("without.mp4", false)] {
            let path = dir.path().join(name);
            let said = begin_with(&ctx, &json!({"do": "begin", "title": "One", "sound": sound}), a_bar(), path.clone(), (0, 0)).await.unwrap();
            assert!(said.contains("everything this computer plays") == sound && !said.contains("cannot be heard"), "{said}");
            let played = tokio::process::Command::new("paplay").arg(&tone).status().await.unwrap();
            assert!(played.success());
            let out = run(&ctx, &json!({"do": "end"})).await;
            println!("{}", out.output);
            assert_eq!(out.output.contains("2 s of sound"), sound, "{}", out.output);
            let heard = meccha_watch::watch(&path, &meccha_watch::Options::default()).unwrap();
            assert_eq!(heard.text.contains("sound 48000 Hz, stereo"), sound, "{}", heard.text);
        }
    }

    // Forgotten by the agent, it ends with its reply; one that was begun for
    // the person goes on until they stop it. Both are whole films then.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_film_ends_with_the_reply_unless_it_is_for_the_person() {
        if !can() {
            println!("skipped: no ffmpeg here");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for (session, goes_on) in [("record-reply", false), ("record-person", true)] {
            let ctx = at(dir.path(), session);
            let path = dir.path().join(format!("{session}.mp4"));
            let input = json!({"do": "begin", "title": "First", "goes_on": goes_on});
            let said = begin_with(&ctx, &input, a_bar(), path.clone(), (0, 0)).await.unwrap();
            assert!(said.contains("320x200") && said.contains("\"First\" begins at 0:00"), "{said}");
            assert!(begin(&ctx, &json!({"of": "x", "to": "y"})).await.unwrap_err().contains("already"));
            assert!(sign().is_some() && now_here(session).iter().any(|n| n["name"] == "a bar" && n["goes_on"] == goes_on));
            tokio::time::sleep(Duration::from_millis(700)).await;
            reply_over(session).await;
            assert_eq!(path.exists(), !goes_on, "{session}");
            if goes_on {
                assert!(run(&ctx, &json!({"do": "chapter", "title": "Second"})).await.output.contains("\"Second\" begins at 0:0"));
                heed(session, "Stop recording.");
                let until = Instant::now() + Duration::from_secs(20);
                while !registry::has_notices(session) && Instant::now() < until {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert!(path.exists());
            }
            assert!(mine(session).is_none() && ctx.state.read_files.lock().unwrap().contains(&path));
            assert!(meccha_watch::watch(&path, &meccha_watch::Options::default()).is_ok(), "it can be played");
        }
    }

    // Goes from a window to another one and to both, and is told what it does
    // not see: where it works outside of it, and that one was closed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_a_film_shows_changes_at_any_moment_and_what_it_misses_is_told() {
        if !can() {
            println!("skipped: no ffmpeg here");
            return;
        }
        struct Ends(Bar, Arc<AtomicBool>);
        impl Views for Ends {
            fn next(&mut self) -> Look {
                let look = self.0.next();
                if self.1.load(Ordering::SeqCst) { Look::Gone("its window was closed".into()) } else { look }
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let session = "record-many";
        let ctx = at(dir.path(), session);
        let path = dir.path().join("many.mp4");
        begin_with(&ctx, &json!({"do": "begin", "title": "First"}), a_bar(), path.clone(), (0, 0)).await.unwrap();
        let one = mine(session).unwrap();
        let (none, closed) = (dir.path().to_path_buf(), Arc::new(AtomicBool::new(false)));
        let second = || {
            let closed = closed.clone();
            (part("Wire", Of::Window, Some(2)), Heeded::of(session, "Wire", Box::new(move || Ok(Box::new(Ends(Bar(0), closed)) as Box<dyn Views>))))
        };
        // Outside of what it shows: said once. Inside nothing is said.
        pointer(session, 1, 5, 5, true);
        assert!(!registry::has_notices(session));
        (0..3).for_each(|_| pointer(session, 2, 5, 5, true));
        acts(session);
        let told = registry::take_notices(session);
        assert!(told.len() == 2 && told[0].contains("shows a bar") && told[0].contains("another window") && told[1].contains("the browser's page"), "{told:?}");
        // In the middle of the chapter, then with one of its own, side by side.
        let said = one.goes(&json!({}), &none, Some(vec![second()]), None).unwrap();
        assert!(said.contains("The film shows Wire from") && one.name() == "Wire", "{said}");
        pointer(session, 2, 5, 5, true);
        assert!(!registry::has_notices(session));
        let both = || a_bar().into_iter().chain([second()]).collect::<Vec<_>>();
        let said = one.goes(&json!({}), &none, Some(both()), Some(("Both".into(), None, None))).unwrap();
        assert!(said.contains("\"Both\" begins at") && said.contains("times as large as it is") && one.name() == "a bar and Wire", "{said}");
        // The same again opens nothing.
        let was = Arc::as_ptr(&lock(&one.on).clone());
        one.goes(&json!({}), &none, Some(both()), Some(("Still both".into(), None, None))).unwrap();
        assert_eq!(Arc::as_ptr(&lock(&one.on).clone()), was);
        closed.store(true, Ordering::SeqCst);
        let until = Instant::now() + Duration::from_secs(20);
        while !registry::has_notices(session) && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let told = registry::take_notices(session).join("");
        assert!(told.contains("Wire is gone: its window was closed"), "{told}");
        // What cannot be filmed is said, and it goes on as it was.
        let why = one.goes(&json!({}), &none, Some(vec![second()]), None).unwrap_err();
        assert!(why.contains("Wire cannot be filmed") && one.name() == "a bar and Wire", "{why}");
        let out = run(&ctx, &json!({"do": "show"})).await;
        assert!(out.is_error && out.output.contains("of is missing"), "{}", out.output);
        let out = run(&ctx, &json!({"do": "end"})).await;
        assert!(!out.is_error && out.output.contains("First; ") && out.output.contains("Still both") && !out.output.contains("ended before"), "{}", out.output);
        assert!(path.exists() && !registry::has_notices(session));
    }

    // Without a voice on this computer the film goes on without the sentence.
    #[test]
    fn a_sentence_that_cannot_be_spoken_is_told_and_the_chapter_begins() {
        if !can() {
            println!("skipped: no ffmpeg here");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let film = Recording::begin(&dir.path().join("a.mp4"), bar(), None, false).unwrap();
        let named = |title: &str| Step { title: title.into(), ..Step::default() };
        let voices = Mutex::default();
        let said = chapter(&film, named("One"), None, Some("Hello."), &voices, |_| Err("no voice is installed".into())).unwrap();
        assert!(said.contains("Nothing is spoken: no voice is installed") && lock(&voices).is_empty(), "{said}");
        let said = chapter(&film, named("Two"), None, Some("Hello."), &voices, |_| Ok(Spoken { rate: 8_000, sound: vec![0.1; 16_000], by: "Ada".into() })).unwrap();
        assert_eq!(*lock(&voices), ["Ada"]);
        assert!(said.contains("takes 2 s"), "{said}");
        // Without a sentence it has the time that was asked for.
        chapter(&film, Step { least: 3.0, ..named("Three") }, None, None, &voices, |_| unreachable!()).unwrap();
        let done = film.end().unwrap();
        assert!(done.seconds >= 5.0 && done.held > 3.5, "{done:?}");
    }
}
