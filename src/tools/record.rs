//! Record: a film of a window, the browser's page or the screen, taken while
//! the agent works there (the film is made in `meccha_watch::record`).
//!
//! It never runs unseen: the person reads that it began and where it goes, the
//! footer says it as long as it lasts, their stop ends it, and so does the end
//! of the agent's reply, unless it was begun for something they do themselves.
//! However it ends, what was recorded until then is a finished film.

mod caption;
pub(crate) mod page;

use self::caption::{Caption, Captioned};
use super::watch::{self, Source};
use super::{registry, AppState, ToolContext, ToolOutcome};
use crate::config::resolve_user_path;
use crate::provider::ToolDef;
use crate::voice::talk::mouth::{Mouth, System};
use futures_util::future::BoxFuture;
use meccha_watch::record::{self as film, Done, Hidden, Recording, STILL};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub const NAME: &str = "Record";
/// How long Meccha's own end waits for its films.
const AT_THE_END: Duration = Duration::from_secs(5);

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        NAME,
        "Films a window, the browser's page or the screen while you work in it with your other tools: a walkthrough, a how-to, or proof of what happened. It goes on beside your work until end.\n\
         begin starts it: of says what, to is the .mp4 file. Open everything and try the steps first, so that the film shows only what it is about. chapter before each step: title names it, say is a sentence that is spoken over it, in the language of the text; with captions the title is also to be read under the picture. Then do the step; a chapter lasts at least as long as its sentence or as reading its caption takes, and you never wait for it. end finishes the file.\n\
         While nothing changes the film stands still after two seconds: your thinking is not in it. real_time leaves nothing out, for proof and where the time itself matters.\n\
         Film the one window it is about; the whole screen only if the person asked for that. Everything it shows is in the film, tokens and names too: look at it with Watch before you hand it on. For others, cover writes a second film with solid black in the places you say (film, to, hide); titles, captions and spoken words are not covered by that. It has no sound of the computer's.",
        json!({
            "type": "object",
            "properties": {
                "do": {"type": "string", "enum": ["begin", "chapter", "end", "cover"]},
                "of": {"type": "string", "description": "begin: a window's title or program, \"browser\" for the page you work in, or \"screen\"."},
                "to": {"type": "string", "description": "begin and cover: the .mp4 file to make; it must not be there yet."},
                "film": {"type": "string", "description": "cover: the film to cover places in. It stays as it is."},
                "hide": {"type": "array", "description": "cover: what is not to be seen.", "items": {"type": "object", "properties": {
                    "from": {"type": "number", "description": "Seconds of the film."},
                    "until": {"type": "number", "description": "Seconds of the film."},
                    "at": {"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "[x, y, width, height] in the film's own pixels."}
                }, "required": ["from", "until", "at"]}},
                "title": {"type": "string", "description": "The name of the chapter that begins now, a few words. With begin: of the first one."},
                "say": {"type": "string", "description": "What is spoken from now on: one or two short sentences."},
                "seconds": {"type": "number", "description": "How long this chapter is to be seen at least, for a film of a certain length."},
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
    End,
    Cover,
}

fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input[key].as_str().map(str::trim).filter(|t| !t.is_empty())
}

fn asked(input: &Value) -> Option<Do> {
    match text(input, "do").map(str::to_lowercase).as_deref() {
        Some("begin" | "start") => Some(Do::Begin),
        Some("chapter" | "step" | "say") => Some(Do::Chapter),
        Some("end" | "stop" | "finish") => Some(Do::End),
        Some("cover" | "hide") => Some(Do::Cover),
        Some(_) => None,
        None if text(input, "of").is_some() && text(input, "to").is_some() => Some(Do::Begin),
        None if text(input, "title").or(text(input, "say")).is_some() => Some(Do::Chapter),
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
        _ => registry::Access::ReadOnly,
    }
}

pub fn label(input: &Value) -> String {
    let of = match asked(input) {
        Some(Do::Begin) => text(input, "of"),
        Some(Do::Chapter) => text(input, "title").or(text(input, "say")),
        Some(Do::Cover) => text(input, "film"),
        _ => None,
    };
    of.unwrap_or(if asked(input) == Some(Do::End) { "end" } else { "" }).to_string()
}

/// One film that is being made.
struct Going {
    session: String,
    helper: bool,
    /// What it is of, for the person.
    name: String,
    path: PathBuf,
    shown: String,
    goes_on: bool,
    film: Mutex<Option<Recording>>,
    caption: Option<Caption>,
    sits: watch::Sits,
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
    fn chapter(&self, title: &str, say: Option<&str>, seconds: Option<f64>) -> Result<String, String> {
        let least = seconds.unwrap_or(if self.caption.is_some() { reads(title) } else { 0.0 });
        let film = lock(&self.film);
        let said = chapter(film.as_ref().ok_or("The recording has ended already.")?, title, say, least, spoken)?;
        // Only now: until here the sentence before was spoken.
        Ok(match self.caption.as_ref().map(|c| c.says(title)) {
            Some(Err(why)) => format!("{said} No caption is shown: {why}."),
            _ => said,
        })
    }

    /// Finishes the film. Takes as long as putting it together does.
    fn ends(&self) -> Result<String, String> {
        let film = lock(&self.film).take().ok_or("The recording has ended already.")?;
        let done = film.end()?;
        self.state.read_files.lock().unwrap_or_else(|p| p.into_inner()).insert(self.path.clone());
        self.state.mark_edited(&self.path);
        Ok(told(&self.shown, &done))
    }

    /// The same where no call waits for it: the person reads how it went.
    fn ends_by_itself(&self, why: &str) -> String {
        let said = match self.ends() {
            Ok(said) => said,
            Err(why) => why,
        };
        watch::chat(format!("The recording of {} ended{why}. {}", self.name, said.lines().next().unwrap_or_default()));
        said
    }
}

fn clock(seconds: f64) -> String {
    let all = seconds.round() as u64;
    format!("{}:{:02}", all / 60, all % 60)
}

/// What the agent has to know of a finished film.
fn told(shown: &str, done: &Done) -> String {
    let mut out = format!("The film is {shown}: {}, {}x{}.", clock(done.seconds), done.size.0, done.size.1);
    if !done.chapters.is_empty() {
        let all: Vec<String> = done.chapters.iter().map(|c| format!("{} {}", clock(c.at), c.title)).collect();
        out += &format!("\nChapters: {}.", all.join("; "));
    }
    if done.left_out >= 1.0 {
        out += &format!("\nNot in it: {:.0} s in which nothing changed.", done.left_out);
    }
    if done.held >= 1.0 {
        out += &format!("\nFor {:.0} s of it the last picture stands, until a chapter had its time.", done.held);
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

/// A sentence as sound, by this computer's own voice.
fn spoken(sentence: &str) -> Result<(u32, Vec<f32>), String> {
    /// Kept: beginning anew takes most of a second on some systems.
    static MOUTH: Mutex<Option<System>> = Mutex::new(None);
    let language = crate::voice::aloud::detect(sentence).unwrap_or("en");
    let (mut rate, mut sound) = (0, Vec::new());
    lock(&MOUTH).get_or_insert_with(System::new).say(sentence, language, &mut |r: u32, piece: &[f32]| {
        rate = r;
        sound.extend_from_slice(piece);
        true
    }).map_err(|e| e.to_string())?;
    if rate == 0 || sound.is_empty() { Err("the voice gave no sound".into()) } else { Ok((rate, sound)) }
}

/// Seconds somebody needs to read a title.
fn reads(title: &str) -> f64 {
    (1.0 + 0.4 * title.split_whitespace().count() as f64).max(2.5)
}

/// Begins a chapter that lasts at least `least` seconds; gives what is to be
/// told of it.
fn chapter(film: &Recording, title: &str, say: Option<&str>, least: f64, voice: impl Fn(&str) -> Result<(u32, Vec<f32>), String>) -> Result<String, String> {
    let (mut sound, note) = match say.map(voice) {
        None => (None, String::new()),
        Some(Ok(sound)) => {
            let long = sound.1.len() as f64 / f64::from(sound.0);
            (Some(sound), format!(" Its sentence takes {long:.0} s; go on meanwhile."))
        }
        // The film is worth having without it.
        Some(Err(why)) => (None, format!(" Nothing is spoken: {why}.")),
    };
    if least > 0.0 {
        // Silence takes its time as a sentence does.
        let (rate, samples) = sound.get_or_insert_with(|| (8_000, Vec::new()));
        let long = (least.min(600.0) * f64::from(*rate)) as usize;
        samples.resize(samples.len().max(long), 0.0);
    }
    let at = film.chapter(title, sound)?;
    Ok(format!("\"{title}\" begins at {}.{note}", clock(at)))
}

/// The words of a chapter, and how long it is to be seen: a sentence alone
/// names it as well.
fn words(input: &Value) -> Option<(String, Option<String>, Option<f64>)> {
    let (title, say) = (text(input, "title"), text(input, "say"));
    let name = title.map(str::to_string).or_else(|| Some(super::truncate_text(say?, 60)))?;
    // Small models send numbers as text.
    let seconds = input["seconds"].as_f64().or_else(|| input["seconds"].as_str()?.trim().parse().ok()).filter(|s| s.is_finite() && *s > 0.0);
    Some((name, say.map(str::to_string), seconds))
}

/// What is filmed, by its name for the person.
async fn source(ctx: &ToolContext, of: &str) -> Result<(String, watch::Opens, watch::Sits), String> {
    let plain = of.to_lowercase();
    let plain = plain.trim_start_matches("the ").trim_start_matches("your ").trim_start_matches("my ");
    if matches!(plain, "browser" | "page" | "tab" | "browser's page" | "web page") {
        let Some((inst, _, tab)) = super::browser::at_hand(&ctx.session_id) else {
            return Err("You have no page open in the browser: open it first, then begin.".into());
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
        return Ok(("the browser's page".into(), page::opens(inst, tab), watch::Sits::default()));
    }
    let source = match watch::source(of) {
        Source::Camera => return Err("The camera is not recorded: its pictures are never kept.".into()),
        Source::Screen(name) => Source::Screen(name),
        _ => Source::Window(of.to_string()),
    };
    watch::window_or_screen(&source, None, None).await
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
        return Err(format!("You are recording {} into {} already: end that first.", one.name, one.shown));
    }
    let of = text(input, "of").ok_or("of is missing: a window's title or program, browser, or screen.")?;
    let to = file(input).ok_or("to is missing: the .mp4 file to make.")?;
    let (name, opens, sits) = source(ctx, of).await?;
    begin_with(ctx, input, name, resolve_user_path(&to, &ctx.cwd), opens, sits).await
}

async fn begin_with(ctx: &ToolContext, input: &Value, name: String, path: PathBuf, opens: watch::Opens, sits: watch::Sits) -> Result<String, String> {
    let shown = super::fs_tools::rel_display(&ctx.cwd, &path);
    let still = (input["real_time"] != json!(true)).then_some(STILL);
    let caption = (input["captions"] == json!(true)).then(Caption::default);
    let opens: watch::Opens = match caption.clone() {
        Some(caption) => Box::new(move || Ok(Box::new(Captioned::new(opens()?, caption)) as Box<dyn meccha_watch::stream::Views>)),
        None => opens,
    };
    let halt = Halt(Arc::default());
    let (dropped, words, to, going) = (halt.0.clone(), words(input), path.clone(), Going {
        session: ctx.session_id.clone(),
        helper: ctx.depth > 0,
        name: name.clone(),
        path,
        shown: shown.clone(),
        goes_on: input["goes_on"] == json!(true),
        film: Mutex::new(None),
        caption,
        sits,
        state: ctx.state.clone(),
    });
    let begun = tokio::task::spawn_blocking(move || {
        let film = Recording::begin(&to, opens, still)?;
        // Known before anything else can fail or wait: a stop finds it.
        let size = film.size();
        *lock(&going.film) = Some(film);
        let going = Arc::new(going);
        lock(&GOING).push(going.clone());
        registry::bump();
        if dropped.load(Ordering::SeqCst) {
            // Nobody has heard of it, and it shows nothing.
            for one in taken(|one| std::ptr::eq(one, &*going)) {
                if one.ends().is_ok() {
                    let _ = std::fs::remove_file(&to);
                }
            }
            return Err(String::new());
        }
        let first = words.map(|(title, say, seconds)| going.chapter(&title, say.as_deref(), seconds)).transpose();
        if first.is_err() {
            // It broke off at once: nothing goes on that nobody ends.
            drop(taken(|one| std::ptr::eq(one, &*going)));
        }
        Ok::<_, String>((size, first?.map(|said| format!(" {said}")).unwrap_or_default()))
    });
    let ((w, h), first) = begun.await.map_err(|e| format!("The recording could not begin: {e}."))??;
    watch::chat(format!("Recording {name} into {shown}. Stop, or \"stop recording\", ends it."));
    let ends = if input["goes_on"] == json!(true) { "It goes on after your reply; end it when they are done. The person was told how to end it as well." } else { "It ends with your reply at the latest." };
    Ok(format!("Recording {name} ({w}x{h}) into {shown}.{first} {ends}"))
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let done = match asked(input) {
            Some(Do::Begin) => begin(ctx, input).await,
            Some(Do::Cover) => cover(ctx, input).await,
            Some(what) => match mine(&ctx.session_id) {
                Some(one) => goes_on(one, what, input).await,
                None => Err("You are not recording anything: begin first.".into()),
            },
            None => Err("do is begin, chapter, end or cover.".into()),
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
pub(crate) fn pointer(session: &str, x: i32, y: i32, pressed: bool) {
    let Some(one) = mine(session) else { return };
    let Some((from, size)) = *lock(&one.sits) else { return };
    let Some((x, y)) = in_picture((x, y), [from.x, from.y, from.w, from.h], size) else { return };
    let Ok(film) = one.film.try_lock() else { return };
    if let Some(film) = &*film {
        film.pointer(x, y, pressed);
    }
}

/// A place of the desktop in the picture of a part of it. On a fine screen a
/// picture may have more points than the desktop counts.
fn in_picture((x, y): (i32, i32), [left, top, w, h]: [i32; 4], size: (u32, u32)) -> Option<(i32, i32)> {
    let inside = (left..left + w).contains(&x) && (top..top + h).contains(&y);
    let at = |v: i32, all: i32, points: u32| (f64::from(v) * f64::from(points) / f64::from(all)).round() as i32;
    inside.then(|| (at(x - left, w, size.0), at(y - top, h, size.1)))
}

async fn goes_on(one: Arc<Going>, what: Do, input: &Value) -> Result<String, String> {
    if what == Do::End {
        // Taken out here: a stop at the same moment finds nothing to end.
        let Some(one) = taken(|o| std::ptr::eq(o, &*one)).pop() else { return Err("The recording has ended already.".into()) };
        let name = one.name.clone();
        let said = tokio::task::spawn_blocking(move || one.ends()).await.map_err(|e| e.to_string())??;
        watch::chat(format!("The recording of {name} has ended."));
        return Ok(said);
    }
    let (title, say, seconds) = words(input).ok_or("title is missing: what the chapter is called, or say, what is spoken.")?;
    tokio::task::spawn_blocking(move || one.chapter(&title, say.as_deref(), seconds)).await.map_err(|e| e.to_string())?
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
    lock(&GOING).last().map(|one| format!("recording {}", one.name))
}

/// For `state` of docs/LIVE.md.
pub(crate) fn now_here(session: &str) -> Vec<Value> {
    lock(&GOING).iter().filter(|one| one.session == session || one.helper).map(|one| json!({"name": one.name, "to": one.path.display().to_string(), "goes_on": one.goes_on})).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};
    use meccha_watch::record::{Chapter, Unseen};
    use meccha_watch::stream::{Look, Views};
    use std::time::Instant;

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
            left_out: 40.0, held: 0.2, unseen: vec![Unseen { at: 12.0, seconds: 3.0, why: "its window is minimised".into() }], over: None, pace: 12.0, in_browsers: true,
        };
        let said = told("a.mp4", &done);
        for part in ["a.mp4: 1:02, 980x620", "0:00 Open it; 0:31 Save", "40 s in which nothing changed", "At 0:12 there are 3 s missing: its window is minimised"] {
            assert!(said.contains(part), "{part} in {said}");
        }
        assert!(!said.contains("last picture stands") && !said.contains("Browsers do not"));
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
        assert!(!dir.path().join("a.mp4").exists());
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
            let said = begin_with(&ctx, &input, "a bar".into(), path.clone(), bar(), watch::Sits::default()).await.unwrap();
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

    // Without a voice on this computer the film goes on without the sentence.
    #[test]
    fn a_sentence_that_cannot_be_spoken_is_told_and_the_chapter_begins() {
        if !can() {
            println!("skipped: no ffmpeg here");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let film = Recording::begin(&dir.path().join("a.mp4"), bar(), None).unwrap();
        let said = chapter(&film, "One", Some("Hello."), 0.0, |_| Err("no voice is installed".into())).unwrap();
        assert!(said.contains("Nothing is spoken: no voice is installed"), "{said}");
        let said = chapter(&film, "Two", Some("Hello."), 0.0, |_| Ok((8_000, vec![0.1; 16_000]))).unwrap();
        assert!(said.contains("takes 2 s"), "{said}");
        // Without a sentence it has the time that was asked for.
        chapter(&film, "Three", None, 3.0, |_| unreachable!()).unwrap();
        let done = film.end().unwrap();
        assert!(done.seconds >= 5.0 && done.held > 3.5, "{done:?}");
    }
}
