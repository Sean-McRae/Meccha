//! The first look: before work starts, Mech itself opens the real things a
//! request rests on.
//!
//! A model that feels sure does not look, whatever its instructions say,
//! and works from a memory that may be wrong. So the looking does not
//! depend on it: one short question names what the request rests on out in
//! the world (often nothing), Mech runs the searches, opens the best pages
//! and pictures at the same time, and gives what it found with the request.
//! It is information, never a gate: the model may look further, or
//! elsewhere.
//!
//! - Nothing is added for a request that rests on nothing outside.
//! - Nobody waits for more than the first sight of the real thing. Searches
//!   start while the question is still being answered; telling the real ones
//!   from the rest, the names of the field and further subjects go on beside
//!   the work and reach it as messages ([`Looking`]).
//! - A model that is ahead of its look is held once, before its second step
//!   ([`Looking::real`]): it may look around or start, but never builds on
//!   without having seen it. An answer ends the work, and what comes after it
//!   is dropped.
//! - The searches are ordinary WebSearch and WebFetch calls: the same
//!   rules, hooks and taint. Where they would have to ask, none runs; what
//!   sets the best apart needs no web and is still asked, beside the work and
//!   once it takes a first step: talk takes none ([`Looking::under_way`]).
//! - No search says anything of the person's: each query is held against
//!   their words and files before it goes out ([`crate::discreet`]).
//! - Where a server does one thing at a time, a question of ours would make
//!   the person wait for their answer. There nothing is asked beside the work:
//!   the agent itself says what its request rests on, as its first step
//!   ([`TOOL`]), and sees what was found before its next one. The look asks
//!   the model nothing then: it fetches side by side, picks the passages by
//!   their words, and which pictures are the real thing and what sets the best
//!   apart is for the agent to judge.
//! - Setting `lookFirst: false` turns it off.

use crate::agent::AgentEvent;
use crate::originals::{self, Shown};
use crate::models::{CallOptions, Effort};
use crate::provider::{Block, ChatRequest, Delta, Message, ToolDef};
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::{join_all, BoxFuture};
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;

pub mod moments;
pub mod unbacked;

pub const OPEN: &str = "<first_look>";
/// How long the start of the work waits for the first sight of the real
/// thing. Most have it by then; else it comes with the next step.
const START: Duration = if cfg!(test) { Duration::from_millis(700) } else { Duration::from_secs(30) };
/// Nets for a server that hangs, not a pace: a small machine takes a minute
/// for an answer a large one gives in seconds.
const ASK_TIME: Duration = Duration::from_secs(120);
/// From the start of the look, how long work that is ahead of it is held.
const HOLD: Duration = Duration::from_secs(120);
/// How long the slower of the sources are waited for once each thing asked
/// for has something to show. They follow with the next step.
const LATE: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(5) };
/// For everything after the question. Nobody waits for it.
const LOOK_TIME: Duration = Duration::from_secs(300);
/// For a search after [`CRAFT`]; the names stand without it.
const CRAFT_TIME: Duration = Duration::from_secs(60);
const MAX_LOOKS: usize = 4;
/// Sheets of pictures attached at the start, and in all: more would crowd
/// out the request, and every call sends them again.
const MAX_SHEETS: usize = 2;
const ALL_SHEETS: usize = 4;

const SYSTEM: &str = "Somebody is about to do the request below. Before the work starts, you decide what has to be looked up on the web, because what a model remembers is a guess that feels like knowledge. Answer right away: they are waiting, and the work itself comes later.

Look up the real thing the result will be held against:
- what it must resemble, imitate, belong with, replace or work with: the thing itself, not a guide about making things like it;
- how the best current work of this kind looks, reads or is built, when the person wants something made and names no example;
- facts that decide the result and can be wrong or out of date: versions, interfaces, prices, rules, dates, people, events;
- for a question of what is known, disputed, recommended or true out in the world: the newest findings and what was corrected since, however well it seems to be known.

Nothing has to be looked up when everything it needs is in the request, the conversation or the person's own files: most questions about their files, fixes, renames, small edits, small programs with ordinary tools, and talk.

Reply with only JSON, in this order:
{\"personal\": false, \"own\": [], \"hard\": false, \"look\": [{\"for\": \"what to see or learn, in a few words\", \"alone\": \"\", \"search\": \"the search\", \"originals\": [\"a search\", \"another\", \"a third\"], \"pictures\": true}], \"made\": \"\", \"time\": {\"said\": \"\", \"minutes\": 0}}
- \"personal\": true when it is about somebody's own life or affairs, the person's or that of people they know: health, money, work, family, home, quarrels, letters and papers of theirs, anything they would not tell a stranger. Then look only when it cannot be done well without knowing something from outside (a rule, a rate, what a term means), and ask for that in general, as if for anybody: nothing that says it happened to them. Writing, sorting, explaining or advising that needs no such thing: \"look\": [].
- \"own\": every name of a private person or of a firm, school, doctor or office they deal with, every address, password and number of theirs in the request, the files and the conversation, each as it is written there. Never what is known to everybody and has to be looked up. [] when there is none.
- \"time\": only when the person says how long the work may take or when they need it: \"said\", their own words copied exactly, and the minutes that leaves. How long the thing itself lasts is not it.
- \"hard\": true when an ordinary attempt would come out only passable: something made whose quality shows, or something to solve, decide or find out that takes a method. false for plain questions, fixes, renames, small edits and talk.
- \"made\": only when something is to be made whose quality counts and that is not ordinary code or text: one search for how the people who get the best results make this kind of thing today, whatever they make it with: the whole way of working, its programs, models and materials. Else \"\".
- Where files are shown, search for the exact kind of thing they are about, not for the subject in general, and never with names, numbers or sentences taken from them.
- Only what the request itself asks for: nothing for extras, variants or later steps nobody mentioned.
- Usually one, at most 4. When something is made, the first is the part of it that people will look at or test hardest: that part itself, not the setting it stands in. Then one more for each other thing they will look at just as closely, if there are any: who is in it, what it is about, the place it happens in. \"alone\", for that one: how it is seen or tested by itself while it is being made, in a few words; else \"\". \"look\": [] and \"made\": \"\" when there is nothing.
- \"pictures\": true whenever the thing, or what will be made, is something people look at: drawn, designed, rendered, built or laid out. Then add \"originals\": three short searches for places that keep many originals of exactly that part, each a different kind of place and in different words: a complete list or database of them, an archive or collection of the files themselves, a wiki or gallery page. For something built in space, one of the three asks for the same one from all its sides: front, side, back, drawings with measures. Not reviews; screenshots only when what will be made is itself a scene, a page or a screen: then the best finished ones of its kind are the originals.
- Word a search as a page that shows the thing would: its full proper name (spelling corrected) and the exact part of it that is meant, in its own terms; no words such as style, example, reference or tutorial. Never private details: no paths, keys, personal names of private people, or the person's own data.";

/// Asked beside [`SYSTEM`], as a question of its own: it takes a model
/// longer, and what it takes must not cost the look at the real thing.
const CRAFT: &str = "Somebody is about to do the request below. You are the expert in its field. Before the work starts, you say what the best at it do that an ordinary attempt does not. You know this: answer right away, the work itself comes later.

Reply with only JSON:
{\"ready\": [], \"supplies\": [{\"what\": \"what it is\", \"search\": \"where it is\", \"run\": \"\", \"get\": \"\"}], \"methods\": [{\"gives\": \"what the person will notice\", \"method\": \"its name in the field\", \"search\": \"a few search words for how it is done\"}]}
- \"supplies\": what whoever does this best has open in front of them before starting. For something made: the program or instrument it is really made with (one that people of the trade use, that costs nothing and that the maker can drive without a screen), and the real assets the best work starts from when the trade builds on them: high-quality models, textures, environments, sound, fonts, sample projects, open libraries. A ready asset is an ingredient the maker fits and finishes, not a finished piece to hand over unchanged. It says nothing about what the person receives on its own. \"run\": the command that starts it, if it is a program, else \"\"; \"get\": how to have it for nothing in a folder of one's own, without rights over the machine. And what they keep looking at while making it: drawings with measures, photographs of the real thing from every side, recordings to listen to. For something found out, decided, solved or repaired: the records, standards, measurements and test cases nobody serious works without. Each with a search for the place that has it, for whatever will be looked at closest first. Only what this very request needs; [] where a pen would do. At most 4.
- \"methods\": when something is to be made, solved or found out that an ordinary attempt would do only passably: what sets the best results of this kind apart, the most telling first: as many as make a difference that shows, a few for something small, a dozen for something large. The person says what they want to get or feel, and mostly does not know what brings it about; you do. \"gives\": the difference it makes, in plain words. \"method\": the exact name that people who do this for a living use for what produces it: something that can be carried out, never a quality (professional, clean, stunning, thorough name nothing anybody can do). \"search\": how it is done with the means this work will use. Begin with whoever will use the result: who they are, on what device, when and how they open it, what they do with it first. Unless they said otherwise, what they get opens with a click where they are, with nothing to install, type or know. Then cover each part of it: what an ordinary attempt would leave out, fake or get wrong there, and what cures that. Do not forget the hardest part, and how the result is proved right. Else [].
- Keep each entry to one line. {\"methods\": [], \"supplies\": []} for questions with a plain answer, fixes, renames, small edits and talk. Never private details in a search: no paths, keys, personal names of private people, or the person's own data.";

/// Asked with the first list in sight: a model that has just named what came
/// to mind first sees what is missing from it, part by part.
const MORE: &str = "You are the best there is in the field of the request below. An able colleague listed what will set the result apart. Go through the finished work in your mind part by part, near and far, at rest and in motion (or, for something found out, step by step), and say what is still missing: what the real thing or the best one does there, that nobody would get from this list. Name each by the exact term the field uses. Reply with only JSON: {\"methods\": [{\"gives\": \"what the person will notice\", \"method\": \"its name in the field\", \"search\": \"a few search words for how it is done\"}]}";
/// The form asks for what is ready here like for the rest: what only stands
/// beside the form is left out of a short answer.
const PAIRS: &str = "\"hard\": false, \"skills\": [{\"skill\": \"its name\", \"for\": \"the part of the work it is for\"}]";
/// Added to [`SYSTEM`] then, with their list.
const PAIR: &str = "This is ready here for whoever does the work: skills, each of which tells how experts do one kind of work, step by step, and tools and tool servers they have at hand. Say what of it this request needs, by what has to be done, not by the subject alone. \"skills\" in the JSON: each by its name, of whatever kind it is, with the part of the work it is \"for\" in the words whoever is at that part would use, in the order the work gets to them. One is enough for a part. \"skills\": [] when nothing of it helps with what has to be done, which is so for most requests.\nWhat is ready:\n";
/// The same where the web may not be asked without the person's word.
const PAIR_ONLY: &str = "Somebody is about to do the request below. Reply with only JSON: {\"hard\": false}. Answer right away: they are waiting.";
const CHOOSE: &str = "The numbered sheets (A, B, C) show pictures found for a request, and under them are the pages the searches named. Say which pictures are the very thing the result will be held against, in its own original form: finished pieces by whoever makes them best, as many of one kind as there are.

What counts depends on what will be made. For one thing, pictures of that thing on its own; one that only contains it somewhere (a scene, a sheet of mixed things, a screenshot) is none. For a whole (a scene, a place, a room, a page, a screen, a game, a film), pictures of such a whole, as it really looks or as the best finished work shows it.

Never originals: an advert, a logo, a product with the picture printed on it, and what somebody made after the original (a base, a template, a redraw, fan art, a tutorial). One picture shown several times (printed, framed, cropped, in other colors) counts once. Of equally good ones take those that show more detail; their sizes are listed. For something built in space, views of the same one from different sides are worth more than many from one side. When there is nothing better, name none and look on: a page that is a complete list, database, archive or gallery of the pieces usually has the originals.

Reply with only JSON: {\"real\": [\"A3\", \"B1\"], \"open\": [], \"search\": \"\"}\n- \"real\": the originals, the most useful first.
Only when fewer than four originals of one kind are there: \"open\", the numbers of up to three listed pages most likely to keep them, and \"search\", a search in other words for a place that keeps them all.";

/// The words of the form in [`SYSTEM`].
const SAMPLE: &[&str] = &["the search", "what to see or learn, in a few words"];

/// The person's files, so that a question about them is not taken for one
/// about the world: named in the request, or at hand.
fn files(cwd: &std::path::Path) -> String {
    let mut names: Vec<String> = std::fs::read_dir(cwd).into_iter().flatten().flatten().filter_map(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        let folder = || e.file_type().is_ok_and(|t| t.is_dir() || t.is_symlink() && e.path().is_dir());
        (!name.starts_with('.')).then(|| if folder() { format!("{name}/") } else { name })
    }).take(400).collect();
    names.sort();
    let more = names.len().saturating_sub(40);
    names.truncate(40);
    match (names.is_empty(), more) {
        (true, _) => "The person's folder is empty.\n".into(),
        (_, 0) => format!("In the person's folder, for whoever does the work to read: {}\n", names.join(", ")),
        (_, n) => format!("In the person's folder, for whoever does the work to read: {} and {n} more\n", names.join(", ")),
    }
}

/// Characters of given files shown to the side questions, and up to how many
/// things in a folder all of them count as given.
const GIVEN: usize = 6_000;
const FEW: usize = 8;

/// What the person put there for this request, where it is short: files the
/// request names, or all of a folder with little in it. A question about a
/// letter or a list is asked in general by who does not know what it says.
fn given(ctx: &ToolContext, prompt: &str) -> String {
    let mut all: Vec<PathBuf> = std::fs::read_dir(&ctx.cwd).into_iter().flatten().flatten().map(|e| e.path()).take(400).collect();
    all.retain(|p| p.file_name().is_some_and(|n| !n.to_string_lossy().starts_with('.')));
    all.sort();
    let few = all.len() <= FEW;
    let mut out = String::new();
    for path in all {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // By its name first: a file nobody means is not even looked at.
        if !(few || prompt.contains(&name)) || crate::security::secrets::secret_name(&name) {
            continue;
        }
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() as usize <= GIVEN) {
            continue;
        }
        if !matches!(ctx.permissions.check("Read", &json!({"file_path": path.display().to_string()})), crate::permissions::Decision::Allow) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        if out.len() + text.len() <= GIVEN {
            out.push_str(&format!("<file name=\"{name}\">\n{}\n</file>\n", text.trim()));
        }
    }
    out
}

/// What stands before a passage of [`handed`].
const HANDED: &str = "<already_read>";

/// The small files of the person's folder that the request names, by their
/// name or by something defined in them, read for it: a small model answers
/// about them from memory without opening them, and any model is spared the
/// step. Each once; what was read before is in the conversation.
pub(crate) async fn handed(ctx: &ToolContext, prompt: &str) -> Option<String> {
    let words: std::collections::HashSet<&str> = prompt.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| w.chars().count() > 2).collect();
    let mut all: Vec<PathBuf> = std::fs::read_dir(&ctx.cwd).ok()?.flatten().map(|e| e.path()).take(400).collect();
    all.retain(|p| p.file_name().is_some_and(|n| !n.to_string_lossy().starts_with('.')));
    all.sort();
    let few = all.len() <= FEW;
    let mut room = GIVEN;
    let mut out = String::new();
    for path in all {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !(few || prompt.contains(&name)) {
            continue;
        }
        let size = std::fs::metadata(&path).ok().filter(|m| m.is_file()).map_or(0, |m| m.len() as usize);
        if size == 0 || size > room || crate::security::secrets::secret_name(&name) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let defines = || crate::code::outline::outline(&path, &text).is_some_and(|o| o.symbols.iter().any(|s| words.contains(s.name.as_str())));
        if !prompt.contains(&name) && !(few && defines()) {
            continue;
        }
        let known = |p: &PathBuf| ctx.state.read_files.lock().unwrap().contains(p);
        if known(&path) || path.canonicalize().is_ok_and(|p| known(&p)) {
            continue;
        }
        let input = json!({"file_path": path.display().to_string()});
        if !matches!(ctx.permissions.check("Read", &input), crate::permissions::Decision::Allow) {
            continue;
        }
        let read = crate::tools::registry::guarded_call(ctx, "Read", &input).await;
        if !read.is_error {
            room -= size;
            out.push_str(&format!("<file name=\"{name}\">\n{}\n</file>\n", read.output.trim_end()));
        }
    }
    (!out.is_empty()).then(|| format!("{HANDED}\nFrom the person's folder, as Read shows it now:\n{out}</already_read>"))
}

/// How many pages are offered for opening.
const MAX_PAGES: usize = 14;

pub fn enabled(app: &crate::config::AppConfigFile) -> bool {
    // Scripted conversations in tests must not lose replies to this question.
    app.look_first.unwrap_or(!cfg!(test))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub what: String,
    /// The part the result is judged by first: how it is seen or tested by
    /// itself. Empty for everything else.
    pub alone: String,
    pub search: String,
    /// For pictures: other wordings, for where the originals are kept.
    pub originals: Vec<String>,
    pub pictures: bool,
    /// Of the finds kept from earlier looks, the one that shows it, from 1.
    pub kept: usize,
    /// Pages to open before any that a search names: whoever says it first.
    pub open: Vec<String>,
    /// The usual pages did not do before: elsewhere from the start.
    pub wide: bool,
}

/// The looks in a model's reply, however it wrapped the JSON.
pub fn parse(reply: &str) -> Vec<Look> {
    object(reply).map(|v| looks(&v)).unwrap_or_default()
}

fn looks(value: &Value) -> Vec<Look> {
    let mut out: Vec<Look> = Vec::new();
    for item in value["look"].as_array().into_iter().flatten() {
        let text = |k: &str| item[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
        let search: String = text("search").chars().take(200).collect();
        // The form handed back unfilled is no answer.
        if SAMPLE.contains(&search.to_lowercase().as_str()) || SAMPLE.contains(&text("for").to_lowercase().as_str()) {
            continue;
        }
        // Whoever would look for a path on the web did not understand what
        // was asked: the rest of such an answer is no better.
        if crate::tools::web::is_path(&search) {
            return Vec::new();
        }
        if search.is_empty() || out.iter().any(|l| l.search.eq_ignore_ascii_case(&search)) {
            continue;
        }
        let given: Vec<&str> = match &item["originals"] {
            Value::String(one) => vec![one.as_str()],
            many => many.as_array().into_iter().flatten().filter_map(Value::as_str).collect(),
        };
        let mut originals: Vec<String> = Vec::new();
        // Whoever names places for originals means pictures, however the
        // rest was filled in.
        let said = item["pictures"] == false || item["pictures"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("false"));
        let pictures = item["pictures"] == true || item["pictures"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("true")) || (!given.is_empty() && !said);
        for words in given.into_iter() {
            let words: String = words.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
            if !words.is_empty() && !std::iter::once(&search).chain(&originals).any(|o| o.eq_ignore_ascii_case(&words)) {
                originals.push(words);
            }
        }
        originals.truncate(3);
        out.push(Look { what: text("for"), alone: text("alone"), search, originals, pictures, kept: item["kept"].as_u64().map(|n| n as usize).or_else(|| item["kept"].as_str()?.trim().parse().ok()).unwrap_or(0), open: addresses(&item["open"]), wide: item["wide"] == true });
    }
    out.truncate(MAX_LOOKS);
    out
}

/// Addresses in a list of an answer.
fn addresses(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|url| url.starts_with("https://")).map(str::to_string).collect()
}

/// The search for how such a thing is made now, in the same reply.
fn way(value: &Value) -> Option<String> {
    let search: String = value["made"].as_str()?.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
    (search.chars().count() > 5).then_some(search)
}

/// The JSON object in a reply, without what was thought on the way to it.
pub(crate) fn object(reply: &str) -> Option<Value> {
    let after = reply.rsplit_once("</think>").map_or(reply, |(_, r)| r);
    let (start, end) = after.find('{').zip(after.rfind('}')).filter(|(s, e)| s < e)?;
    serde_json::from_str::<Value>(&after[start..=end]).ok().or_else(|| Some(unfinished(&after[start..])?.0)).filter(Value::is_object)
}

/// What an answer still being written already says to look at: an entry
/// counts once it is closed.
fn so_far(text: &str) -> Option<Value> {
    let (mut value, open) = unfinished(&text[text.find('{')?..])?;
    // The answer and its list are open, and nothing else.
    if open > 2 {
        value["look"].as_array_mut()?.pop();
    }
    Some(value)
}

/// An answer that stops in the middle, up to its last whole entry: what was
/// said until then is as good as it was. With it, how much was still open.
fn unfinished(text: &str) -> Option<(Value, usize)> {
    let (mut open, mut quoted, mut escaped) = (Vec::new(), false, false);
    let mut whole = None;
    for (i, c) in text.char_indices() {
        if quoted {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            '{' => open.push('}'),
            '[' => open.push(']'),
            '}' | ']' => {
                if open.pop() != Some(c) {
                    break;
                }
                whole = Some((i + 1, open.iter().rev().collect::<String>()));
            }
            _ => {}
        }
    }
    let (end, close) = whole?;
    Some((serde_json::from_str(&format!("{}{close}", &text[..end])).ok()?, close.len()))
}

/// How a side question is asked: briefly, where the model can be told so.
/// Each is small, and somebody waits for it or for the server it keeps busy.
fn briefly(ctx: &ToolContext, model: &str) -> CallOptions {
    let effort = &ctx.runtime.provider.profile(model).profile.effort;
    let known = [Effort::Low, Effort::Off].into_iter().find(|e| effort.patch(*e).is_some());
    let effort = if effort.default == Some(Effort::Off) { Effort::Off } else { known.unwrap_or(Effort::Low) };
    CallOptions { effort: Some(effort), ..CallOptions::default() }
}

/// A reply that holds an answer. No answer is not the answer "nothing": a
/// model that thought until its room was used up, wrote broken JSON or lost
/// its connection is asked once more, with more room and all the thinking
/// it wants. `heard` gets the answer so far each time a piece of it closes.
pub(crate) async fn answered(ctx: &ToolContext, request: ChatRequest, heard: Option<&UnboundedSender<String>>) -> Option<String> {
    let options = briefly(ctx, &request.model);
    asked(ctx, request, options, heard).await.ok().flatten()
}

/// [`answered`] for a question that takes no thought. Where the work stands
/// still for it, it gets none.
pub(crate) async fn sorted(ctx: &ToolContext, request: ChatRequest) -> Option<String> {
    let mut options = briefly(ctx, &request.model);
    if !ctx.runtime.provider.at_once(&request.model) {
        let off = ctx.runtime.provider.profile(&request.model).profile.effort.patch(Effort::Off).is_some();
        options = CallOptions { no_thought: true, effort: if off { Some(Effort::Off) } else { options.effort }, ..options };
        // Behind the work's own beginning. Some models are told their effort
        // before everything else: another one would begin another way.
        if !request.tools.is_empty() {
            let own = ctx.runtime.provider.models.resolve(&request.model).profile.effort.step(true);
            options = CallOptions { effort: if off { options.effort } else { own }, no_thought: true, ..CallOptions::lane(crate::models::Lane::SideShared) };
        }
    }
    asked(ctx, request, options, None).await.ok().flatten()
}

/// [`answered`], and whether the server answered at all: `Err` where it did
/// not, which the work's own call says better. Where a server does one thing
/// at a time it goes out when the work needs nothing of the model, and is
/// dropped and asked anew when it does.
async fn asked(ctx: &ToolContext, request: ChatRequest, options: CallOptions, heard: Option<&UnboundedSender<String>>) -> Result<Option<String>, ()> {
    let in_line = !ctx.runtime.provider.at_once(&request.model);
    asked_in(in_line, ctx, request, options, heard).await
}

/// [`answered`] where there is room for somebody beside the work, and the
/// question is whether they come: it takes that room, and is not put off
/// until the work needs nothing of the model. Work in short steps never does.
pub(crate) async fn answered_beside(ctx: &ToolContext, request: ChatRequest) -> Option<String> {
    let options = briefly(ctx, &request.model);
    asked_in(false, ctx, request, options, None).await.ok().flatten()
}

async fn asked_in(in_line: bool, ctx: &ToolContext, mut request: ChatRequest, mut options: CallOptions, heard: Option<&UnboundedSender<String>>) -> Result<Option<String>, ()> {
    let mut last = Err(());
    let until = Instant::now() + ASK_TIME;
    let provider = &ctx.runtime.provider;
    for _ in 0..2 {
        let text = Mutex::new(String::new());
        let on_delta = |delta: Delta| {
            if let (Delta::Text(more), Some(tx)) = (delta, heard) {
                let mut text = text.lock().unwrap();
                text.push_str(&more);
                if more.contains(['}', ']']) {
                    let _ = tx.send(text.clone());
                }
            }
        };
        let on_retry = |_: crate::provider::RetryStatus| text.lock().unwrap().clear();
        let reply = async {
            loop {
                if in_line {
                    provider.reach.free().await;
                }
                text.lock().unwrap().clear();
                tokio::select! {
                    reply = provider.stream_with_options(&request, options, &on_delta, &on_retry) => return reply,
                    _ = provider.reach.needed(), if in_line => {}
                }
            }
        };
        let Ok(reply) = tokio::time::timeout_at(until, reply).await else { return last };
        last = if reply.is_ok() { Ok(None) } else { Err(()) };
        if let Ok(reply) = reply {
            let text = reply.text();
            if object(&text).is_some() {
                return Ok(Some(text));
            }
        }
        request.max_tokens *= 2;
        options = CallOptions::lane(options.lane);
    }
    last
}

/// What sets the best results apart: the difference it makes, what the field
/// calls it, and a search for how it is done.
#[derive(Clone, Debug, PartialEq)]
struct Method {
    gives: String,
    name: String,
    search: String,
}

/// A person describes what they want; what brings it about has a name they
/// need not know. The model mostly does, once it is asked.
fn methods(reply: &str) -> Vec<Method> {
    named(reply, "methods", "method", 24)
}

/// What the best take ready, and what is known about having it here.
fn supplies(reply: &str) -> Vec<(Method, String)> {
    let all = object(reply).unwrap_or_default();
    let text = |item: &Value, k: &str| item[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect::<String>();
    named(reply, "supplies", "what", 6).into_iter().map(|m| {
        let item = all["supplies"].as_array().into_iter().flatten().find(|i| text(i, "what").eq_ignore_ascii_case(&m.name)).cloned().unwrap_or_default();
        let here = at_hand(&text(&item, "run"), &text(&item, "get"));
        (m, here)
    }).collect()
}

/// Whether a program named as a means is on this machine, and how to have it
/// if not: found out later, a maker settles for something lesser.
fn at_hand(run: &str, get: &str) -> String {
    let program = run.split_whitespace().next().unwrap_or("");
    if program.is_empty() || !program.chars().all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c)) {
        return String::new();
    }
    match crate::tools::sandbox::which(program) {
        Some(path) => format!("\n  Here: {}", meccha_sys::path::shown(path)),
        None if get.is_empty() => format!("\n  The command {program} was not found here. If it can be had for nothing in a folder of the person's, get it before the first draft."),
        None => format!("\n  The command {program} was not found here. Before the first draft, not after it: {get}"),
    }
}

fn named(reply: &str, list: &str, called: &str, most: usize) -> Vec<Method> {
    let mut out: Vec<Method> = Vec::new();
    for item in object(reply).unwrap_or_default()[list].as_array().into_iter().flatten() {
        let text = |k: &str| item[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect::<String>();
        let (gives, name, search) = (text("gives"), text(called), text("search"));
        if name.is_empty() || matches!(name.to_lowercase().as_str(), "its name in the field" | "none" | "n/a") || name == "what it is" || out.iter().any(|m| m.name.eq_ignore_ascii_case(&name)) {
            continue;
        }
        out.push(Method { gives, search: if search == "how it is done" || search == "a few search words for how it is done" || search == "where it is" { String::new() } else { search }, name });
    }
    out.truncate(most);
    out
}

/// How many of the methods are looked up, how much is told of one, and of
/// how many between two steps.
const LOOKED_UP: usize = 12;
const METHOD_TEXT: usize = 900;
const IN_HAND: usize = 2;

const APART: &str = "What sets the best of this kind apart, by the names the field uses. Worked out for this request, which need not have named any of it. Take what serves it, leave what does not, add what is missing; read up on one before you build on it, and see that the result really has it. This list was made before there was a result. Once there is one, go on the same way: look at it as the expert who sees it for the first time, say what is wrong with it first, name the method that cures that, do it, look again.\n";
const TAKEN: &str = "What the best at this work with and look at, with where a search says it is. Use the real instrument for the parts people look at closest: a shape, a surface or a sound made in the program the trade makes it with has a finish that code written by hand, out of plain shapes, does not reach. See what is on this machine first, the installed skills too; Plugins finds what drives a program well. What is missing and free belongs into a folder of the person's before the first draft: with a lesser means the whole work stays lesser. These are your tools; what the person gets is something else, and opens for them with a click. Look at the real thing from every side and measure it while making yours. Building on the best real work is the trade's method, not a shortcut: start from the best real model, sample, texture, environment, library or reference implementation you can get, fit it to this request and finish it as your own; do not hand over an untouched download as the whole work, and name what it builds on. Unless the person asked for a ready-made piece, what is delivered is your own work made here.\n";

fn by_name(list: &[Method], found: impl Fn(usize) -> String) -> String {
    let line = |(i, m): (usize, &Method)| format!("- {}{}{}", m.name, if m.gives.is_empty() { String::new() } else { format!(": {}", m.gives) }, found(i));
    list.iter().enumerate().map(line).collect::<Vec<_>>().join("\n")
}

/// What a search says about each, as each comes in.
async fn searched(ctx: &ToolContext, list: &[Method], found: impl Fn(usize, String)) {
    join_all(list.iter().enumerate().take(LOOKED_UP).filter(|(_, m)| !m.search.is_empty()).map(|(i, m)| {
        let found = &found;
        async move {
            if let Ok(got) = tokio::time::timeout(CRAFT_TIME, call(ctx, "WebSearch", json!({"query": m.search}))).await {
                if !got.is_error {
                    found(i, got.output);
                }
            }
        }
    })).await;
}

/// The methods by name, at once. How one is done is told when the work is at
/// it: twelve at a time are more than anybody reads before starting.
async fn craft(ctx: &ToolContext, methods: Vec<Method>, board: &Board, best: Best<'_>) {
    if methods.is_empty() {
        return;
    }
    best.set(by_name(&methods, |_| String::new()), "", None);
    drop(best);
    let words: Vec<Vec<String>> = methods.iter().map(|m| telling_words(&m.name)).collect();
    // A word that several share tells none of them.
    let own = |i: usize| {
        let own: Vec<String> = words[i].iter().filter(|w| words.iter().filter(|l| l.contains(w)).count() == 1).cloned().collect();
        if own.is_empty() { words[i].clone() } else { own }
    };
    searched(ctx, &methods, |i, output| {
        let text = format!("- {}\n{}", methods[i].name, clip(&results(&output, 3, 400), METHOD_TEXT));
        board.change(|s| s.how.push(How { words: own(i), text }));
    }).await;
}

/// What the best take ready, and the first places a search names for it.
async fn supplied(ctx: &ToolContext, supplies: Vec<(Method, String)>, best: Best<'_>) {
    if supplies.is_empty() {
        return;
    }
    let (supplies, here): (Vec<Method>, Vec<String>) = supplies.into_iter().unzip();
    best.set(by_name(&supplies, |i| here[i].clone()), "", None);
    let places = Mutex::new(vec![String::new(); supplies.len()]);
    searched(ctx, &supplies, |i, output| places.lock().unwrap()[i] = results(&output, 2, 0).lines().map(|l| format!("\n  {l}")).collect()).await;
    let places = places.into_inner().unwrap();
    if places.iter().any(|p| !p.is_empty()) {
        best.set(by_name(&supplies, |i| format!("{}{}", here[i], places[i])), "", None);
    }
}

/// The words of a name that work on it would use.
fn telling_words(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in name.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        if (word.chars().count() > 3 || !word.is_ascii()) && !word.is_empty() && !out.iter().any(|w| w == word) {
            out.push(word.to_string());
        }
    }
    out
}

/// The first results of a search, without what a search engine says about
/// itself: title and address, and up to `most` characters of each text.
fn results(output: &str, count: usize, most: usize) -> String {
    entries(output, count, most).join("\n")
}

fn entries(output: &str, count: usize, most: usize) -> Vec<String> {
    let lines: Vec<&str> = output.lines().collect();
    pages(output).into_iter().take(count).map(|(title, url)| {
        let at = lines.iter().position(|l| l.trim() == url).unwrap_or(0);
        let text = lines.get(at + 1).map(|l| l.trim()).filter(|l| most > 0 && !l.is_empty() && !l.starts_with("via ")).map(|l| format!("\n  {}", clip(l, most).replace('\n', " "))).unwrap_or_default();
        format!("- {title}: {url}{text}")
    }).collect()
}

/// What a page says, without its address book and table of contents.
fn said_there(output: &str) -> String {
    let body = output.split_once("\n\n").map_or(output, |(_, b)| b);
    let body = match body.split_once("Sections that best match the prompt") {
        Some((_, sections)) => sections.split_once("\n\n").map_or(sections, |(_, b)| b),
        None => body,
    };
    body.lines().filter(|l| !(l.starts_with("[chars ") && l.ends_with(']'))).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// The words of a page without where its links lead, and a line of links only
/// once: such lists are mostly addresses, and those would count as words.
fn plain(text: &str) -> String {
    static LINK: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let link = LINK.get_or_init(|| regex::Regex::new(r"!?\[((?:[^\[\]]|\[[^\[\]]*\])*)\]\([^()\s]*(?:\([^()\s]*\)[^()\s]*)*\)").unwrap());
    let mut seen = std::collections::HashSet::new();
    text.lines().filter_map(|line| {
        let words = link.replace_all(line, "$1");
        let same = matches!(words, std::borrow::Cow::Borrowed(_));
        (same || seen.insert(words.trim().to_string())).then(|| words.into_owned())
    }).collect::<Vec<_>>().join("\n")
}

/// What of a page answers `wanted`, in `room` characters: how it begins, which
/// says what it is, and the parts that say the most of it, in their order.
fn passages(text: &str, wanted: &str, room: usize) -> String {
    use crate::research::chunks;
    let text = plain(text);
    if text.chars().count() <= room {
        return text.trim().to_string();
    }
    let all = chunks::chunk_text(&text, &chunks::headings_from_markdown(&text), 500);
    let Some((begins, rest)) = all.split_first() else { return clip(&text, room) };
    let lead = clip(begins.text.trim(), room / 5);
    let best = chunks::best_chunks(rest, wanted, room.saturating_sub(lead.chars().count()));
    if best.is_empty() {
        return clip(&text, room);
    }
    let mut out = lead;
    let mut end = begins.end;
    for part in &best {
        out.push_str(if part.start > end + 2 { "\n[…]\n" } else { "\n\n" });
        if let Some(heading) = part.heading.as_deref().filter(|h| part.start > end + 2 && !part.text.contains(*h)) {
            out.push_str(&format!("({heading}) "));
        }
        out.push_str(part.text.trim());
        end = part.end;
    }
    clip(&out, room + 200)
}

/// Where to look when the pages of a search do not hold the answer: what was
/// made, with its source and its faults, what others asked, what was found
/// out, and what is known.
const PLACES: &[&str] = &["github.com", "stackoverflow.com", "arxiv.org", "en.wikipedia.org", "archive.org"];
/// The share of what was asked for that a page has to speak of to count as
/// an answer.
const ANSWERS: f64 = 0.6;

/// The page of each of [`PLACES`] that speaks most of what is looked for.
async fn other_places(ctx: &ToolContext, search: &str, terms: &[String], known: &[(String, String)]) -> Vec<(String, String)> {
    let found = join_all(PLACES.iter().map(|place| call(ctx, "WebSearch", json!({"query": search, "allowed_domains": [place]})))).await;
    let mut out: Vec<(f64, (String, String))> = found.iter().filter(|f| !f.is_error).filter_map(|f| {
        let texts = entries(&f.output, usize::MAX, 300);
        pages(&f.output).into_iter().zip(texts).filter(|((_, url), _)| !known.iter().any(|(_, k)| k == url)).map(|(page, text)| (crate::research::rank::coverage(&text.to_lowercase(), terms), page)).max_by(|a, b| a.0.total_cmp(&b.0))
    }).filter(|(about, _)| *about > 0.0).collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.into_iter().map(|(_, page)| page).take(READ).collect()
}

/// How many pages are opened side by side, and of how many it is told.
const OPENED: usize = 5;
const READ: usize = 3;

/// The words of a search that name something: written with a capital, a digit
/// or a point within. A page without them is about something else, however
/// many of the common words it has. Of what kind an error is (`TypeError`)
/// names nothing: many a page about it leaves that out.
fn names_in(search: &str) -> Vec<String> {
    let kind = |word: &str| !word.contains('.') && ["Error", "Exception", "Warning"].iter().any(|k| word.ends_with(k));
    let names = |word: &&str| !kind(word.trim_end_matches([':', ','])) && (word.chars().any(|c| c.is_uppercase() || c.is_numeric()) || word.trim_matches('.').contains('.'));
    crate::research::rank::content_terms(&search.split_whitespace().filter(names).collect::<Vec<_>>().join(" "))
}

/// Search, open the best pages, and tell what they say; what was found and
/// not opened is named, for the work to open when it needs it.
///
/// Where these pages do not hold it, the next look goes elsewhere by itself:
/// to the places that keep what was made and what was asked ([`PLACES`]).
/// `first` are opened before all others.
async fn read_up(ctx: &ToolContext, search: &str, wanted: &str, first: &[String], wide: bool, best: &Best<'_>) {
    use crate::research::rank::coverage;
    let given = first.len();
    let mut found = call(ctx, "WebSearch", json!({"query": search})).await;
    let mut elsewhere = !wide;
    if found.is_error {
        if first.is_empty() && !wide {
            return;
        }
        found.output.clear();
    }
    if !found.output.is_empty() {
        best.meanwhile(clip(&results(&found.output, 6, 300), best.room()), None);
    }
    let wanted = format!("{wanted} {search}");
    let terms = crate::research::rank::content_terms(&wanted);
    // Those about the thing itself first, else in the order of the search: a
    // poor one is full of pages that share only the common words.
    let names = names_in(search);
    let about: Vec<f64> = entries(&found.output, usize::MAX, 300).iter().map(|e| coverage(&e.to_lowercase(), &names)).collect();
    let most = about.iter().copied().fold(0.0, f64::max);
    let mut named: Vec<_> = pages(&found.output).into_iter().zip(about).collect();
    named.sort_by_key(|(_, about)| *about < most * 0.5);
    let mut named: Vec<_> = first.iter().map(|url| (place(url), url.clone())).chain(named.into_iter().map(|(page, _)| page)).collect();
    if wide {
        named.extend(other_places(ctx, search, &terms, &named).await);
    }
    let cache = crate::research::cache::cache_root(&ctx.cwd, &ctx.session_dir);
    let open = |at: usize, url: String| {
        let (wanted, cache) = (&wanted, &cache);
        async move {
            let url = &url;
            let page = call(ctx, "WebFetch", json!({"url": url, "prompt": wanted})).await;
            if page.is_error {
                return (at, String::new());
            }
            // The page as a whole, where it was kept: what was shown of it is
            // a choice already.
            let whole = crate::research::citations::fetched_page(&ctx.session_id, url, cache).map(|entry| entry.text).filter(|text| !text.trim().is_empty());
            (at, crate::tools::web::without_programs(&whole.unwrap_or_else(|| said_there(&page.output))).to_string())
        }
    };
    let several = given + if wide { 2 * OPENED } else { OPENED };
    let mut opening: FuturesUnordered<_> = named.iter().take(several).enumerate().map(|(at, (_, url))| open(at, url.clone())).collect();
    let mut read: Vec<(usize, [f64; 2], String)> = Vec::new();
    // A search is worded like the page that answers it.
    let (asked, mut answered) = (crate::research::rank::content_terms(search), false);
    // Each page is told as it comes: nobody waits for the slowest.
    loop {
        let Some((at, text)) = opening.next().await else {
            if answered || !std::mem::replace(&mut elsewhere, false) {
                break;
            }
            let more = other_places(ctx, search, &terms, &named).await;
            for page in more {
                opening.push(open(named.len(), page.1.clone()));
                named.push(page);
            }
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let says = passages(&text, &wanted, 3_000).to_lowercase();
        answered |= coverage(&says, &names) >= ANSWERS && coverage(&says, &asked) >= ANSWERS;
        let says = [coverage(&says, &names), coverage(&says, &terms)];
        read.push((at, says, text));
        read.sort_by_key(|r| r.0);
        let most = [0, 1].map(|n| read.iter().map(|r| r.1[n]).fold(0.0, f64::max));
        // Those that say the most of what was asked, and none that is about
        // something else; of two that say as much, the one named earlier.
        let mut good: Vec<&(usize, [f64; 2], String)> = read.iter().filter(|r| r.0 < given || (r.1[0] >= most[0] * 0.5 && r.1[1] >= most[1] * 0.6)).collect();
        // One has the name and another the matter: then both are told.
        if good.is_empty() {
            good = read.iter().filter(|r| r.1[0] >= most[0] || r.1[1] >= most[1]).collect();
        }
        good.sort_by(|a, b| b.1[0].total_cmp(&a.1[0]).then(b.1[1].total_cmp(&a.1[1])));
        good.truncate(READ);
        good.sort_by_key(|g| g.0);
        let room = best.room() * 3 / 4 / good.len();
        let text: Vec<String> = good.iter().map(|(at, _, text)| format!("{} ({}):\n{}", named[*at].0, named[*at].1, passages(text, &wanted, room))).collect();
        let rest: Vec<String> = named.iter().enumerate().filter(|(at, _)| !good.iter().any(|g| g.0 == *at)).take(5).map(|(_, (title, url))| format!("- {title}: {url}")).collect();
        let rest = if rest.is_empty() { String::new() } else { format!("\n\nFound and not shown; open those that answer what is still open:\n{}", rest.join("\n")) };
        best.set(format!("These are passages; WebFetch shows the rest of a page.\n{}{rest}", text.join("\n\n")), "", None);
    }
}

/// Enough to judge by: so many different ones that go by the name of what is
/// looked for, from more than one place.
const SEVERAL: usize = 8;
/// While there are fewer, the next search is waited for, up to this long from
/// the start of the look.
const PICTURES: Duration = if cfg!(test) { Duration::from_secs(10) } else { Duration::from_secs(45) };
/// Pictures on one sheet, and how many are compared to fill it.
const ON_ONE: usize = 30;
const COMPARED: usize = 40;

/// Pictures for the agent to judge itself: the best of every search together
/// on one sheet, each once. It is told when there are enough to judge by; what
/// comes after that is on a sheet of its own, with nothing the agent has seen.
async fn sheets(ctx: &ToolContext, look: &Look, nth: usize, best: Best<'_>) {
    best.shows();
    let words: Vec<String> = std::iter::once(&look.search).chain(&look.originals).take(if nth == 0 { 4 } else { 2 }).cloned().collect();
    let mut searching: FuturesUnordered<_> = words.into_iter().map(|w| async move { let got = call(ctx, "WebSearch", json!({"query": w, "pictures": true})).await; (w, got) }).collect();
    let into = crate::tools::pictures::folder(ctx, &format!("all {}", look.search)).unwrap_or_else(|_| ctx.session_dir.clone());
    let (at, asked) = (ctx.clone(), look.search.clone());
    let mut found: Vec<Brought> = aside(move || originals::offer(&at, &asked, None)).await.iter().map(|kept| Brought::of(&look.search, kept)).collect();
    let mut new = !found.is_empty();
    // What the agent has seen, and what is ready for it.
    let (mut seen, mut ready): (Vec<Shown>, Vec<Shown>) = (Vec::new(), Vec::new());
    let mut waited = false;
    loop {
        if !std::mem::take(&mut new) {
            tokio::select! {
                got = searching.next() => match got {
                    Some((_, got)) if got.is_error => continue,
                    Some((words, got)) => found.push(Brought::of(&words, &got)),
                    None => return,
                },
                _ = tokio::time::sleep_until(best.board.began + PICTURES), if !waited => {
                    waited = true;
                    if !ready.is_empty() {
                        best.is_enough();
                    }
                    continue;
                }
            }
        }
        if best.was_told() {
            seen.append(&mut ready);
        }
        let (all, had, search, to) = (found.clone(), seen.clone(), look.search.clone(), into.clone());
        let Some(sheet) = aside(move || together(&all, &had, &search, &to)).await else {
            // No pictures yet, or anywhere: what the pages say is something.
            if let Some(one) = found.first().filter(|_| seen.is_empty()) {
                best.meanwhile(clip(&results(&one.said, 5, 300), best.room()), None);
            }
            continue;
        };
        // It took what was there while this was put together: not twice.
        if best.was_told() && !ready.is_empty() {
            new = true;
            continue;
        }
        ready = sheet.pictures;
        let mut pages: Vec<String> = Vec::new();
        for page in found.iter().flat_map(|f| entries(&f.said, 2, 200)) {
            if pages.len() < 4 && !pages.iter().any(|p| p.lines().next() == page.lines().next()) {
                pages.push(page);
            }
        }
        let pages = pages.join("\n");
        let text = format!("{}\n\n{pages}", clip(&sheet.text, best.room() * 3 / 4));
        if waited || sheet.enough || !seen.is_empty() {
            best.set(text, "", sheet.image);
        } else {
            best.meanwhile(text, sheet.image);
        }
    }
}

/// What one search for pictures brought.
#[derive(Clone)]
struct Brought {
    search: String,
    said: String,
    pictures: Vec<Shown>,
    /// The pages it named: title and address.
    pages: Vec<(String, String)>,
}

impl Brought {
    fn of(search: &str, found: &ToolOutcome) -> Brought {
        Brought { search: search.to_string(), said: found.output.clone(), pictures: shown(&found.output), pages: pages(&found.output) }
    }
}

struct Sheet {
    pictures: Vec<Shown>,
    text: String,
    image: Option<Block>,
    enough: bool,
}

/// The best of all that was found and was not seen yet, on one sheet. First
/// those that go by the name of what is looked for, or stand on a page that
/// does; and the more of one page are in, the better the next has to be.
fn together(found: &[Brought], seen: &[Shown], search: &str, into: &Path) -> Option<Sheet> {
    use crate::research::rank::{content_terms, coverage, plain};
    // What speaks for a picture. IT: it goes by the name itself, or is one of
    // a series that does, where this kind of thing is shown. LIKELY: only its
    // page has the name. 1: the name without the kind, as other works of the
    // same maker have it. 0: nothing.
    const IT: u8 = 3;
    const LIKELY: u8 = 2;
    let names: Vec<String> = names_in(search).iter().map(|n| plain(n)).collect();
    let terms = content_terms(&plain(search));
    let kind: Vec<String> = terms.iter().filter(|t| !names.contains(t)).cloned().collect();
    let says = |text: &str| (coverage(text, &names) + coverage(text, &terms)) / 2.0;
    let by = if names.is_empty() { &terms } else { &names };
    // Whether a text is about what a search asked for. A number in a name
    // tells the one meant from its kin.
    let about = |text: &str, by: &[String]| coverage(text, by) >= 0.5 && by.iter().filter(|n| n.chars().any(char::is_numeric)).all(|n| coverage(text, std::slice::from_ref(n)) > 0.0);
    let mut all: Vec<(Shown, f64, u8)> = Vec::new();
    for one in found {
        let asked = content_terms(&plain(&one.search));
        let itself: Vec<String> = one.pictures.iter().map(|s| plain(&format!("{} {}", s.about, s.path.file_stem().unwrap_or_default().to_string_lossy().replace(['-', '_'], " ")))).collect();
        for (s, own) in one.pictures.iter().zip(&itself) {
            if seen.contains(s) {
                continue;
            }
            let title = one.pages.iter().find(|(_, url)| *url == s.page).map_or("", |(title, _)| title.as_str());
            let page = plain(&format!("{title} {}", crate::research::backends::percent_decode(&s.page)));
            let text = format!("{own} {page}");
            // Those made alike for the same page: whoever collects a kind of
            // thing shows several, and may name only some of them in full.
            let near = |x: f64, y: f64| (x - y).abs() <= 0.02 * x;
            let kin: Vec<&String> = one.pictures.iter().zip(&itself).filter(|(b, _)| b.page == s.page && (near(s.size.0, b.size.0) || near(s.size.1, b.size.1))).map(|(_, own)| own).collect();
            let named = about(own, by) || kin.len() >= 4 && kin.iter().filter(|k| about(k, by)).count() >= 2;
            let grade = match (coverage(&text, &kind) > 0.0, named) {
                _ if !about(&text, by) && !about(&text, &asked) => 0,
                (true, true) => IT,
                (true, false) if coverage(own, &terms) > 0.0 || kin.len() >= 4 => LIKELY,
                (false, true) => 1,
                _ => 0,
            };
            all.push((s.clone(), f64::from(grade) + says(own) + says(&page) * 0.8, grade));
        }
    }
    let mut picked: Vec<(Shown, u8)> = Vec::new();
    let mut of_page: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    while picked.len() < COMPARED {
        let worth = |a: &(Shown, f64, u8)| a.1 - of_page.get(&a.0.page).copied().unwrap_or(0) as f64 * 0.04;
        // Of two worth the same the one found first.
        let Some(at) = (0..all.len()).reduce(|a, b| if worth(&all[b]) > worth(&all[a]) { b } else { a }) else { break };
        let (one, _, grade) = all.remove(at);
        *of_page.entry(one.page.clone()).or_default() += 1;
        picked.push((one, grade));
    }
    // Each once, also of what was seen: of one that was framed, cropped or
    // made smaller, the copy that shows the most.
    let stands = meccha_compare::originals(&seen.iter().chain(picked.iter().map(|p| &p.0)).map(|s| s.path.clone()).collect::<Vec<_>>());
    let mut had: std::collections::HashSet<usize> = stands.iter().take(seen.len()).copied().collect();
    let mut new: Vec<(Shown, u8)> = stands.iter().skip(seen.len()).filter(|at| had.insert(**at)).filter_map(|at| picked.get(at.checked_sub(seen.len())?).cloned()).collect();
    let called = new.iter().filter(|p| p.1 == IT).count();
    // With enough that may be it, none that nothing speaks for.
    if new.iter().filter(|p| p.1 >= LIKELY).count() + seen.len() >= SEVERAL {
        new.retain(|p| p.1 > 0);
    }
    new.sort_by_key(|p| std::cmp::Reverse(p.1));
    new.truncate(ON_ONE);
    let places: std::collections::HashSet<String> = new.iter().filter(|p| p.1 == IT).map(|p| crate::research::host_of(&p.0.page)).collect();
    let enough = called >= SEVERAL && places.len() >= 2;
    // One that cannot be opened again has no place on the sheet.
    let (pictures, opened): (Vec<Shown>, Vec<image::RgbaImage>) = new.into_iter().filter_map(|(s, _)| { let img = image::load_from_memory(&std::fs::read(&s.path).ok()?).ok()?.to_rgba8(); Some((s, img)) }).unzip();
    let png = crate::research::pictures::sheet(&opened)?;
    let path = (1..).map(|n| into.join(format!("sheet-{n}.png"))).find(|p| !p.exists())?;
    let dir = into.parent().unwrap_or(into);
    let _ = std::fs::write(&path, &png);
    let list: Vec<String> = pictures.iter().enumerate().map(|(i, s)| {
        let file = s.path.strip_prefix(dir).unwrap_or(&s.path);
        format!("{}. {} · {}×{}{}", i + 1, meccha_sys::path::shown(file), s.size.0, s.size.1, if s.about.is_empty() { String::new() } else { format!(" · {}", s.about.chars().take(60).collect::<String>()) })
    }).collect();
    let mut from: Vec<(&str, Vec<String>)> = Vec::new();
    for (i, s) in pictures.iter().enumerate() {
        match from.iter_mut().find(|(page, _)| *page == s.page) {
            Some((_, at)) => at.push((i + 1).to_string()),
            None => from.push((s.page.as_str(), vec![(i + 1).to_string()])),
        }
    }
    let from: Vec<String> = from.iter().map(|(page, at)| format!("- {page}: {}", at.join(", "))).collect();
    let text = format!("Pictures, numbered as on the sheet {}, in {}:\n{}\nThey are from:\n{}", meccha_sys::path::shown(&path), meccha_sys::path::shown(dir), list.join("\n"), from.join("\n"));
    let image = crate::tools::paint::attach(png, meccha_sys::path::shown(&path));
    Some(Sheet { pictures, text, image, enough })
}

/// Who tells the real ones from the rest, where nobody else is asked.
const YOURS: &str = "Which of these are the thing itself, in its original form, is yours to see: adverts, logos, redraws, templates and things it is printed on are not. Measure the real ones together (Compare, several as reference): your work is held against them from then on. If none is here, search on with pictures for a place that keeps them all.";
/// The same for what brings about the best, where the work is worth it.
const APART_YOURS: &str = "Before the first draft, go through the finished work part by part, beginning with who will use it, how they open it and what they do first: what would an ordinary attempt leave out, fake or get wrong there, and what do people of the trade do instead, with which program and which ready material? Name each by the term the field uses, and look up how those are done that make the most difference.";

/// The pictures a search brought, by number, without the rest of it.
fn sights(output: &str) -> String {
    let all = shown(output);
    let Some(dir) = all.first().and_then(|s| s.path.parent()) else { return results(output, 5, 300) };
    let list: Vec<String> = all.iter().enumerate().map(|(i, s)| format!("{}. {} · {}×{}{}", i + 1, s.path.file_name().unwrap_or_default().to_string_lossy(), s.size.0, s.size.1, if s.about.is_empty() { String::new() } else { format!(" · {}", clip(&s.about, 60)) })).collect();
    format!("Pictures, numbered as on the sheet, in {}:\n{}", meccha_sys::path::shown(dir), list.join("\n"))
}

/// A question about the request in what it stands in. All of `prompt` is shown.
pub(crate) fn question(ctx: &ToolContext, model: &str, system: &str, prompt: &str, recent: &[Message]) -> ChatRequest {
    asking_whole(model, system, prompt, &Around::of(ctx, prompt, recent))
}

/// What a request stands in, gathered once for all that is asked about it.
struct Around {
    /// The folder, and what is given in it.
    folder: String,
    /// What earlier sessions know of the person.
    known: String,
    /// The project and the conversation.
    talk: String,
}

impl Around {
    fn of(ctx: &ToolContext, prompt: &str, recent: &[Message]) -> Around {
        Around {
            folder: files(&ctx.cwd) + &given(ctx, prompt),
            known: crate::memory::pointers::for_side(&ctx.cwd, &ctx.config_dir, prompt, !recent.is_empty()),
            talk: crate::polish::context_from(&ctx.cwd, recent),
        }
    }
}

fn asking(model: &str, system: &str, prompt: &str, around: &Around) -> ChatRequest {
    asking_whole(model, system, &prompt.chars().take(6_000).collect::<String>(), around)
}

fn asking_whole(model: &str, system: &str, prompt: &str, around: &Around) -> ChatRequest {
    let user = format!("<context>\nToday is {}.\n{}{}{}</context>\n<request>\n{prompt}\n</request>", chrono::Local::now().format("%Y-%m-%d"), around.folder, around.known, around.talk);
    // Room to think and still finish: an answer cut off costs a second one.
    ChatRequest::new(model, system, vec![Message::user_text(user)], Vec::new(), 16_000)
}

/// What the side questions are shown and no search may repeat: the person's
/// words, and all else as what stands in their files.
fn own(prompt: &str, recent: &[Message], around: &Around) -> crate::discreet::Own {
    let said = recent.iter().filter(|m| m.role == "user").flat_map(|m| &m.content).filter_map(|b| match b {
        // What stands in angle brackets was put there by Meccha.
        Block::Text { text } if !text.trim_start().starts_with('<') => Some(text.as_str()),
        _ => None,
    });
    let words = said.chain([prompt]).collect::<Vec<_>>().join("\n");
    crate::discreet::Own::new(&words, &format!("{}{}", around.folder, around.talk))
}

/// What sets the best apart, and what they take ready.
async fn expert(ctx: &ToolContext, mut request: ChatRequest, board: &Board, [apart, taken]: [Best<'_>; 2]) {
    // Which of them this computer has the programs for takes a while to see:
    // it is done for who asks, not for every message.
    let dir = ctx.config_dir.clone();
    let offer = tokio::task::spawn_blocking(move || crate::plugins::on_offer(&dir)).await.unwrap_or_default();
    if let Some(Block::Text { text: all }) = request.messages.last_mut().and_then(|m| m.content.last_mut()).filter(|_| !offer.is_empty()) {
        all.insert_str(0, &format!("<ready>\nWays of working that others wrote down and that can be had here, by name. Where one of them holds the craft for a part of this very request, put its name into \"ready\" in your reply, the best one or two for a part. For most requests none does: \"ready\": [].\n{offer}</ready>\n"));
    }
    let Some(reply) = answered(ctx, request.clone(), None).await else { return };
    let (methods, supplies) = (methods(&reply), supplies(&reply));
    let ready: Vec<String> = object(&reply).unwrap_or_default()["ready"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_string)).collect();
    let ready = crate::plugins::for_this(&ctx.config_dir, ready).await;
    if !ready.is_empty() {
        ctx.state.loaded_tools.lock().unwrap().insert("Plugins".into());
        board.part(MAKERS, "", "").set(ready, "", None);
    }
    let more = lacking(ctx, request, methods.clone(), board);
    tokio::join!(craft(ctx, methods, board, apart), supplied(ctx, supplies, taken), more);
}

/// A list this long is for something large: for something small the question
/// asks for a few, and a second one would cost more than it brings.
const LARGE: usize = 6;

/// What the first list lacks, asked while that one is looked up. It is a part
/// of its own once it is there: nobody waits for it, and the first list stands
/// whatever becomes of it.
async fn lacking(ctx: &ToolContext, mut request: ChatRequest, first: Vec<Method>, board: &Board) {
    if first.len() < LARGE {
        return;
    }
    board.change(|s| s.asking_more = true);
    let list: Vec<String> = first.iter().map(|m| format!("- {}", m.name)).collect();
    request.system = MORE.into();
    if let Some(Block::Text { text }) = request.messages.last_mut().and_then(|m| m.content.last_mut()) {
        text.push_str(&format!("\n<list>\n{}\n</list>", list.join("\n")));
    }
    let more = answered(ctx, request, None).await.map(|reply| new_ones(&first, methods(&reply))).unwrap_or_default();
    let best = (!more.is_empty()).then(|| board.part(APART_AT, "What the list above lacks, by the names the field uses:\n", ""));
    board.change(|s| s.asking_more = false);
    if let Some(best) = best {
        craft(ctx, more, board, best).await;
    }
}

/// Those of `more` that say something the list does not: a name whose words
/// all stand in one that is there already is the same thing again.
fn new_ones(first: &[Method], more: Vec<Method>) -> Vec<Method> {
    let words = |m: &Method| m.name.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect::<std::collections::BTreeSet<_>>();
    let mut there: Vec<_> = first.iter().map(words).collect();
    more.into_iter().filter(|m| {
        let own = words(m);
        let new = !there.iter().any(|t| own.is_subset(t));
        there.push(own);
        new
    }).collect()
}

/// Something is to be made: who can make it belongs in sight then.
async fn makers(ctx: &ToolContext, best: Best<'_>) {
    crate::here::find_out(ctx);
    ctx.state.loaded_tools.lock().unwrap().insert("Plugins".into());
    let hands = crate::tools::generate::at_hand(ctx).await;
    if !hands.is_empty() {
        ctx.state.loaded_tools.lock().unwrap().insert("Generate".into());
        best.set(hands, "", None);
    }
}

/// How the people who are best at it make such a thing now: what a search
/// says, and the first pages that open.
async fn practice(ctx: &ToolContext, search: String, best: Best<'_>) {
    read_up(ctx, &search, "the way of working step by step: which programs, models and materials, what each step is given, what is checked, what goes wrong", &[], false, &best).await;
}

/// The tools a look may load for working with what it found.
pub const TOOLS: &[&str] = &["Paint", "Generate"];

/// One call as the agent would make it, shown as such.
pub(crate) async fn call(ctx: &ToolContext, name: &str, mut input: Value) -> ToolOutcome {
    // The person did not ask for this search: nothing of theirs is in it.
    if let Some(own) = ctx.state.own.lock().unwrap().as_ref() {
        if let Some(query) = input["query"].as_str() {
            let Some(general) = own.query(query) else { return ToolOutcome::err("Not looked up: it would have told the web something of the person's.") };
            input["query"] = general.into();
        }
    }
    // The work may be going on by now: no question in the middle of it.
    if !matches!(ctx.permissions.check(name, &input), crate::permissions::Decision::Allow) {
        return ToolOutcome::err("Not looked up: it would have to be asked for.");
    }
    if name == "WebSearch" {
        match crate::scope::searchable(ctx, input["query"].as_str().unwrap_or("")).await {
            Some(query) => input["query"] = json!(query),
            None => return ToolOutcome::err("Not looked up: nothing is left of the search without the address of what is being tested."),
        }
    } else if ctx.state.scope.unsettled() && crate::scope::aims::may_try(name, &input) {
        return ToolOutcome::err("Not looked up: it does more than read a page.");
    }
    let id = format!("toolu_look_{}", uuid::Uuid::new_v4().simple());
    let tell = |event| {
        if let Some(tx) = &ctx.event_tx {
            let _ = tx.send(event);
        }
    };
    let over = |outcome: &ToolOutcome| AgentEvent::ToolResult { tool_use_id: id.clone(), name: name.into(), output: outcome.output.clone(), is_error: outcome.is_error };
    tell(AgentEvent::ToolStart { id: id.clone(), name: name.into(), input: input.clone() });
    #[cfg(test)]
    if let Some(answer) = tests::web(&ctx.cwd).and_then(|web| web(name, &input)) {
        let outcome = answer.await;
        tell(over(&outcome));
        return outcome;
    }
    let outcome = crate::tools::registry::guarded_call(ctx, name, &input).await;
    tell(over(&outcome));
    if !outcome.is_error {
        ctx.state.memory.taint();
        ctx.state.security.note_untrusted(&crate::security::source_label(name, &input, ""), &outcome.output);
    }
    outcome
}

pub(crate) fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}\n[…]", &text[..at]),
        None => text.to_string(),
    }
}

pub(crate) fn shown(output: &str) -> Vec<Shown> {
    let Some((_, list)) = output.split_once("saved as they are on the web in ") else { return Vec::new() };
    let mut lines = list.lines();
    let dir = PathBuf::from(lines.next().unwrap_or("").trim_end_matches(':'));
    lines
        .map_while(|line| {
            let (_, rest) = line.split_once(". ").filter(|(n, _)| n.bytes().all(|b| b.is_ascii_digit()))?;
            let mut parts = rest.split(" · ");
            let (name, size) = (parts.next()?, parts.next()?);
            let (w, h) = size.split_once('×')?;
            let (before, page) = rest.rsplit_once(" · on ").unwrap_or((rest, ""));
            let about = before.splitn(3, " · ").nth(2).unwrap_or("").to_string();
            Some(Shown { path: dir.join(name), size: (w.parse().ok()?, h.parse().ok()?), page: page.to_string(), about })
        })
        .collect()
}

/// Whether something is cut out: drawn at its own size, without a scene.
fn cut_out(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else { return false };
    if matches!(image::guess_format(&bytes), Ok(image::ImageFormat::Jpeg)) {
        return false;
    }
    image::load_from_memory(&bytes).is_ok_and(|i| i.to_rgba8().pixels().any(|p| p[3] < 128))
}

fn area(s: &Shown) -> f64 {
    s.size.0 * s.size.1
}

/// Made for the same use. A cut-out piece has its own size; a photograph or
/// a scene is only saved at one, and what counts is that neither shows far
/// less than the other.
fn alike(a: &(Shown, bool), b: &(Shown, bool)) -> bool {
    let near = |x: f64, y: f64, most: f64| (x / y).max(y / x) < most;
    match (a.1, b.1) {
        (true, true) => near(a.0.size.0, b.0.size.0, 1.5) && near(a.0.size.1, b.0.size.1, 1.5),
        (false, false) => near(area(&a.0), area(&b.0), 9.0),
        _ => false,
    }
}

/// Each picture once: of one that was printed, framed, cropped or made
/// smaller, the copy that shows the most.
fn once(pictures: &[Shown]) -> Vec<Shown> {
    let stands = meccha_compare::originals(&pictures.iter().map(|s| s.path.clone()).collect::<Vec<_>>());
    let mut out: Vec<Shown> = Vec::new();
    for at in stands {
        if !out.contains(&pictures[at]) {
            out.push(pictures[at].clone());
        }
    }
    out
}

/// The most of one kind among these, the one named first leading. Of two
/// kinds with as many, the one that shows more.
fn leading(pictures: &[Shown]) -> Vec<Shown> {
    let all: Vec<(Shown, bool)> = pictures.iter().map(|s| (s.clone(), cut_out(&s.path))).collect();
    let kin = |a: &(Shown, bool)| all.iter().filter(|b| alike(a, b)).count();
    let Some(first) = all.iter().reduce(|best, one| {
        let more = kin(one).cmp(&kin(best));
        if more.is_gt() || (more.is_eq() && !alike(best, one) && area(&one.0) > area(&best.0)) { one } else { best }
    }) else { return Vec::new() };
    std::iter::once(first).chain(all.iter().filter(|s| s.0 != first.0 && alike(first, s))).map(|s| s.0.clone()).collect()
}

/// The largest group of pictures of one kind on one page. Whoever publishes
/// a kind of thing publishes many of them; one picture on many things is one.
fn family(pictures: &[Shown]) -> Vec<Shown> {
    let mut of_page: Vec<(&str, Vec<Shown>)> = Vec::new();
    for s in pictures {
        match of_page.iter_mut().find(|(page, _)| *page == s.page) {
            Some((_, list)) => list.push(s.clone()),
            None => of_page.push((&s.page, vec![s.clone()])),
        }
    }
    let groups = of_page.into_iter().filter(|(_, l)| l.len() >= 3).map(|(_, l)| leading(&once(&l))).filter(|g| g.len() >= 3);
    groups.max_by(|a, b| a.len().cmp(&b.len()).then(area(&a[0]).total_cmp(&area(&b[0])))).unwrap_or_default()
}

/// Work on pictures, away from what must stay quick.
async fn aside<T: Default + Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.unwrap_or_default()
}

/// Which pictures on the sheets are the real thing (sheet, place on it), and
/// a better search when too few are.
async fn choose(ctx: &ToolContext, model: &str, prompt: &str, look: &Look, sheets: &[(Block, Vec<Shown>, Vec<usize>)], pages: &[(String, String)]) -> Chosen {
    let clipped: String = prompt.chars().take(2_000).collect();
    let mut content = vec![Block::Text { text: format!("<request>\n{clipped}\n</request>\nLooked for: {}", if look.what.is_empty() { &look.search } else { &look.what }) }];
    for ((sheet, pictures, stands), name) in sheets.iter().zip(["A", "B", "C"]) {
        let list: Vec<String> = pictures.iter().enumerate().map(|(i, s)| {
            let copy = stands.get(i).filter(|at| **at != i).map(|at| format!(", the same picture as {name}{}", at + 1)).unwrap_or_default();
            format!("{name}{}: {}×{}, {} ({}){copy}", i + 1, s.size.0, s.size.1, if s.about.is_empty() { "no caption" } else { &s.about }, crate::research::host_of(&s.page))
        }).collect();
        content.push(Block::Text { text: format!("Sheet {name}. What each is said to be:\n{}", list.join("\n")) });
        content.push(sheet.clone());
    }
    if !pages.is_empty() {
        let list: Vec<String> = pages.iter().enumerate().map(|(i, (title, url))| format!("{}. {title} ({url})", i + 1)).collect();
        content.push(Block::Text { text: format!("Pages the searches named:\n{}", list.join("\n")) });
    }
    let request = ChatRequest::new(model, CHOOSE, vec![Message::user_blocks(content)], Vec::new(), 6_000);
    let Some(reply) = answered(ctx, request, None).await else { return Chosen::default() };
    picks(&reply, &sheets.iter().map(|(_, l, _)| l.len()).collect::<Vec<_>>(), pages.len())
}

/// What the sheets and pages gave: originals (sheet, place on it), pages to
/// open, and a better search.
#[derive(Default, Debug, PartialEq)]
struct Chosen {
    real: Vec<(usize, usize)>,
    open: Vec<usize>,
    search: String,
}

fn picks(reply: &str, counts: &[usize], pages: usize) -> Chosen {
    let after = reply.rsplit_once("</think>").map(|(_, r)| r).unwrap_or(reply);
    let value: Value = after.find('{').zip(after.rfind('}')).filter(|(s, e)| s < e).and_then(|(s, e)| serde_json::from_str(&after[s..=e]).ok()).unwrap_or_default();
    let mut real: Vec<(usize, usize)> = Vec::new();
    for v in value["real"].as_array().into_iter().flatten() {
        let text = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
        let sheet = text.trim_start().chars().next().map_or(0, |c| match c.to_ascii_uppercase() { 'B' => 1, 'C' => 2, _ => 0 });
        let Ok(n) = text.trim_matches(|c: char| !c.is_ascii_digit()).parse::<usize>() else { continue };
        if (1..=counts.get(sheet).copied().unwrap_or(0)).contains(&n) && !real.contains(&(sheet, n)) {
            real.push((sheet, n));
        }
    }
    let mut open: Vec<usize> = value["open"].as_array().into_iter().flatten().filter_map(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())).map(|n| n as usize).filter(|n| (1..=pages).contains(n)).collect();
    open.truncate(3);
    Chosen { real, open, search: value["search"].as_str().unwrap_or("").trim().chars().take(200).collect() }
}

/// The pages a search result names: title and address.
fn pages(output: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = output.lines().collect();
    lines
        .windows(2)
        .filter_map(|w| {
            let (n, title) = w[0].split_once(". ")?;
            let url = w[1].trim();
            (n.bytes().all(|b| b.is_ascii_digit()) && !n.is_empty() && url.starts_with("http") && !url.contains(' ')).then(|| (title.chars().take(120).collect(), url.to_string()))
        })
        .collect()
}

/// Few of one kind may be a redraw or a template.
const ENOUGH: usize = 4;

/// Whether these are the thing, from sheets to a set of real examples: the ones the model points at,
/// more of the same from where those are, and what they share, measured.
async fn examples(ctx: &ToolContext, board: &Board, prompt: &str, look: &Look, nth: usize, mut found: Vec<ToolOutcome>, kept: bool, keep: &(dyn Fn(&str, Option<Block>) + Sync)) -> bool {
    let mut chosen: Vec<Shown> = Vec::new();
    // Before anybody is asked: a group that is clearly one kind.
    let lists: Vec<Vec<Shown>> = found.iter().map(|f| shown(&f.output)).collect();
    let groups: Vec<Vec<Shown>> = aside(move || lists.iter().map(|l| family(l)).collect()).await;
    if let Some((i, group)) = groups.iter().filter(|_| !kept).enumerate().max_by_key(|(_, g)| g.len()).filter(|(_, g)| !g.is_empty()) {
        keep(&format!("One kind of thing, from {} (perhaps the real ones; the attached sheet tells):\n{}\n\n{}", group[0].page, group.iter().map(|s| format!("- {}", meccha_sys::path::shown(&s.path))).collect::<Vec<_>>().join("\n"), sights(&found[i].output)), found[i].image.clone());
    }
    // The sheets most likely to hold a collection come first.
    let mut order: Vec<usize> = (0..found.len()).collect();
    order.sort_by_key(|i| std::cmp::Reverse(groups.get(*i).map_or(0, Vec::len)));
    // Where one place clearly keeps many, one more sheet is enough to compare.
    order.truncate(if groups.iter().any(|g| g.len() >= 8) { 2 } else { 3 });
    let mut sheets: Vec<ToolOutcome> = order.iter().map(|i| found[*i].clone()).collect();
    let mut opened: Vec<String> = Vec::new();
    // What people look at hardest is worth looking on for the longest.
    let rounds: &[bool] = if nth == 0 { &[true, true, false] } else { &[true, false] };
    for more in rounds.iter().copied() {
        sheets.retain(|f| f.image.is_some());
        let lists: Vec<Vec<Shown>> = sheets.iter().map(|f| shown(&f.output)).collect();
        let files: Vec<Vec<PathBuf>> = lists.iter().map(|l| l.iter().map(|s| s.path.clone()).collect()).collect();
        let stands: Vec<Vec<usize>> = aside(move || files.iter().map(|f| meccha_compare::originals(f)).collect()).await;
        let asked: Vec<(Block, Vec<Shown>, Vec<usize>)> = sheets.iter().zip(&lists).enumerate().filter_map(|(i, (f, l))| Some((f.image.clone()?, l.clone(), stands.get(i).cloned().unwrap_or_default()))).collect();
        let mut listed: Vec<(String, String)> = Vec::new();
        // The first of every search before the second of any.
        let named: Vec<Vec<(String, String)>> = found.iter().map(|f| pages(&f.output)).collect();
        for i in 0..named.iter().map(Vec::len).max().unwrap_or(0) {
            for page in named.iter().filter_map(|n| n.get(i)) {
                if !opened.contains(&page.1) && !listed.iter().any(|l| l.1 == page.1) {
                    listed.push(page.clone());
                }
            }
        }
        listed.truncate(MAX_PAGES);
        let Chosen { real, open, search } = {
            // The model server answers one question faster than several.
            let _turn = board.asking.acquire().await;
            choose(ctx, &board.model, prompt, look, &asked, if more { &listed } else { &[] }).await
        };
        let mut new: Vec<Shown> = Vec::new();
        for (s, n) in real {
            let at = stands.get(s).and_then(|l| l.get(n - 1)).copied().unwrap_or(n - 1);
            if let Some(one) = lists.get(s).and_then(|l| l.get(at)).filter(|one| !new.contains(one)) {
                new.push(one.clone());
            }
        }
        if kept && new.len() < ENOUGH {
            return false;
        }
        // Most of one kind lead: that is where the originals are.
        if new.len() > chosen.len() {
            chosen.splice(0..0, new);
        } else {
            chosen.extend(new);
        }
        let all = std::mem::take(&mut chosen);
        let kind;
        (chosen, kind) = aside(move || { let one = once(&all); let kind = leading(&one).len(); (one, kind) }).await;
        // One or two may be a redraw or a template: a researcher looks on.
        if kind >= ENOUGH || !more || kept || groups.iter().any(|g| g.len() >= 5 && kind >= 3) {
            break;
        }
        let urls: Vec<String> = open.iter().filter_map(|n| Some(listed.get(n - 1)?.1.clone())).collect();
        opened.extend(urls.iter().cloned());
        let page = join_all(urls.iter().map(|u| call(ctx, "WebFetch", json!({"url": u, "prompt": look.what, "pictures": true}))));
        let next = async { if search.is_empty() { None } else { Some(call(ctx, "WebSearch", json!({"query": search, "pictures": true})).await) } };
        let (mut new, searched) = tokio::join!(page, next);
        new.extend(searched);
        found.extend(new.iter().filter(|n| !n.is_error).cloned());
        new.retain(|n| !n.is_error && n.image.is_some());
        if new.is_empty() {
            break;
        }
        new.truncate(3);
        sheets = new;
    }
    // One picture alone can mislead (a redraw, a template); many pieces of
    // one kind, named as what was looked for, rarely do. They lead then.
    if chosen.len() < 3 {
        let terms = crate::research::rank::content_terms(&format!("{} {} {}", look.what, look.search, look.originals.join(" ")));
        let named = |s: &Shown| { let about = s.about.to_lowercase(); terms.iter().any(|t| about.contains(t.as_str())) };
        if let Some(group) = groups.iter().filter(|g| g.len() >= 5 && g.iter().filter(|s| named(s)).count() * 2 > g.len()).max_by_key(|g| g.len()) {
            let alone = std::mem::take(&mut chosen);
            chosen.extend(group.iter().cloned());
            chosen.extend(alone.into_iter().filter(|a| !group.contains(a)));
        }
    }
    let all = chosen.clone();
    let mut set: Vec<Shown> = aside(move || leading(&all)).await;
    let Some(first) = set.first().cloned() else { return false };
    let listed = |set: &[Shown]| {
        let mut text = format!("Real examples, saved as they are (for Compare as reference, for Generate as a picture to start from):\n{}\n", set.iter().map(|s| format!("- {}", meccha_sys::path::shown(&s.path))).collect::<Vec<_>>().join("\n"));
        if let Some(sheet) = first.path.parent().map(|d| d.join("sheet.png")) {
            text.push_str(&format!("Everything the search showed is on {}; the examples come from {}.\n", meccha_sys::path::shown(&sheet), first.page));
        }
        text
    };
    keep(&listed(&chosen), found.iter().find(|f| shown(&f.output).contains(&first)).or(found.first()).and_then(|f| f.image.clone()));
    // More of them, from the page that had the best one.
    if set.len() < 8 && !kept && !first.page.is_empty() {
        let more = call(ctx, "WebFetch", json!({"url": first.page, "prompt": look.what, "pictures": true})).await;
        let (mut all, lead) = (set.clone(), first.clone());
        let new = shown(&more.output);
        let more = aside(move || {
            let lead = (lead.clone(), cut_out(&lead.path));
            all.extend(new.into_iter().map(|s| { let cut = cut_out(&s.path); (s, cut) }).filter(|s| alike(&lead, s)).map(|(s, _)| s));
            once(&all)
        }).await;
        if more.len() >= set.len() {
            set = more;
            set.truncate(12);
        }
    }
    let paths: Vec<String> = set.iter().map(|s| meccha_sys::path::shown(&s.path)).collect();
    let measured = match paths.len() {
        1 => call(ctx, "Compare", json!({"reference": paths[0]})).await,
        _ => call(ctx, "Compare", json!({"reference": paths})).await,
    };
    if set.len() >= ENOUGH && !kept {
        let (dir, all) = (ctx.config_dir.clone(), set.clone());
        // Later requests see these words: none of this person's affairs.
        let words = [&look.what, &look.search].into_iter().chain(&look.originals);
        let words = match ctx.state.own.lock().unwrap().as_ref() {
            Some(own) => words.filter_map(|w| own.query(w)).collect::<Vec<_>>().join(" "),
            None => words.cloned().collect::<Vec<_>>().join(" "),
        };
        if !words.is_empty() {
            let _ = tokio::task::spawn_blocking(move || originals::keep(&dir, &words, &all)).await;
        }
    }
    if measured.is_error {
        return true;
    }
    board.hold(ctx, nth, crate::judge::Held::new(&look.what, set.iter().map(|s| s.path.clone()).collect()));
    keep(&format!("{}\n{}\n", listed(&set), measured.output), measured.image);
    true
}

/// The order in which the work is told: its way of working is chosen first.
const APART_AT: usize = 0;
const TAKEN_AT: usize = 1;
const HOW: usize = 2;
const LOOKS: usize = 3;
const MAKERS: usize = 100;

/// One thing a look finds out. Each stage of it replaces the one before, so
/// a look that runs out of time still gives all it had by then.
#[derive(Default)]
struct Part {
    rank: usize,
    /// What stands before it when it is told, the first time and after.
    lead: String,
    later: String,
    /// The best so far, what was already said with an earlier stage of it,
    /// and a picture.
    now: Option<(String, String, Option<Block>)>,
    told: bool,
    fresh: bool,
    /// The real thing itself is in it, if not yet sorted or measured.
    seen: bool,
    done: bool,
    /// The agent asked to see it: every sheet of it is told with the next
    /// step, and the work is not over before the last.
    owed: bool,
}

/// How one method is done, kept until the work is at it.
struct How {
    words: Vec<String>,
    text: String,
}

#[derive(Default)]
struct State {
    parts: Vec<Part>,
    how: Vec<How>,
    /// A skill was named for the part the work begins with.
    paired: bool,
    /// It is known what there is to look at.
    named: bool,
    /// Something is to be made.
    made: bool,
    /// What the first list lacks is being asked for.
    asking_more: bool,
    over: bool,
    told: bool,
    /// The pictures given so far.
    sheets: Vec<String>,
    /// Whose examples the judge has.
    held: Option<usize>,
}

impl State {
    /// Whether the real thing can be seen, or there is none.
    fn real(&self) -> bool {
        self.over || (self.named && self.parts.iter().filter(|p| p.rank >= LOOKS && p.rank < MAKERS).all(|p| p.seen || p.done))
    }

    /// Whether everything has something to say.
    fn ready(&self) -> bool {
        self.over || (self.named && self.parts.iter().all(|p| p.seen || p.done))
    }

    /// What was found about the methods that `step` is at, those it says the
    /// most of first. Each is given once.
    fn in_hand(&mut self, step: &str) -> Vec<String> {
        let step = step.to_lowercase();
        let share = |h: &How| {
            let there = h.words.iter().filter(|w| step.contains(w.as_str())).count();
            if there >= h.words.len().clamp(1, 2) { there as f32 / h.words.len() as f32 } else { 0.0 }
        };
        let mut at: Vec<(usize, f32)> = self.how.iter().map(share).enumerate().filter(|(_, s)| *s > 0.0).collect();
        at.sort_by(|a, b| b.1.total_cmp(&a.1));
        at.truncate(IN_HAND);
        let out = at.iter().map(|(i, _)| self.how[*i].text.clone()).collect();
        let mut i = 0;
        self.how.retain(|_| { i += 1; !at.iter().any(|(gone, _)| *gone == i - 1) });
        out
    }

    fn settled(&self) -> bool {
        self.over || (self.named && self.parts.iter().all(|p| p.done))
    }
}

/// What the look has found, shared with the work beside it.
struct Board {
    state: Mutex<State>,
    changed: tokio::sync::watch::Sender<()>,
    asking: tokio::sync::Semaphore,
    model: String,
    /// Whether the model may be asked beside the work.
    asks: bool,
    /// Characters for all there is to tell.
    whole: usize,
    /// What earlier looks found, in the order the side question lists it.
    kept: Vec<PathBuf>,
    /// Not the look at the request itself, but one for a moment of its work:
    /// what is known of the person's affairs stays as it is.
    beside: bool,
    began: Instant,
    since: SystemTime,
}

impl Board {
    fn new(model: &str, asks: bool, window: usize, kept: Vec<PathBuf>, named: bool) -> Board {
        Board {
            state: Mutex::new(State { named, ..State::default() }),
            changed: tokio::sync::watch::Sender::new(()),
            asking: tokio::sync::Semaphore::new(1),
            model: model.to_string(),
            asks,
            // At most a tenth of the window (four characters a token), and no
            // more than is read before starting: three thousand tokens.
            whole: (window * 4 / 10).clamp(3_000, 12_000),
            kept,
            beside: false,
            began: Instant::now(),
            since: SystemTime::now(),
        }
    }

    fn part(&self, rank: usize, lead: &str, later: &str) -> Best<'_> {
        let mut state = self.state.lock().unwrap();
        state.parts.push(Part { rank, lead: lead.into(), later: later.into(), ..Part::default() });
        self.changed.send_replace(());
        Best { board: self, at: state.parts.len() - 1 }
    }

    /// The parts for what sets the best apart and what they work with.
    fn names(&self) -> [Best<'_>; 2] {
        [
            self.part(APART_AT, APART, ""),
            self.part(TAKEN_AT, TAKEN, "What the best at this work with and look at, now with where it is:\n"),
        ]
    }

    /// Something is to be made, known for the first time: the part for who
    /// can make it.
    fn to_make(&self) -> Option<Best<'_>> {
        if std::mem::replace(&mut self.state.lock().unwrap().made, true) {
            return None;
        }
        Some(self.part(MAKERS, "Made for exactly one kind of making, and yours to direct with Generate (action list with a name tells how to use one well):\n", ""))
    }

    fn change(&self, how: impl FnOnce(&mut State)) {
        how(&mut self.state.lock().unwrap());
        self.changed.send_replace(());
    }

    async fn until(&self, ready: impl Fn(&State) -> bool) {
        let mut news = self.changed.subscribe();
        while !ready(&self.state.lock().unwrap()) {
            if news.changed().await.is_err() {
                return;
            }
        }
    }

    /// The work is held against the examples of what people look at hardest,
    /// and what was made while they were looked for counts as made.
    fn hold(&self, ctx: &ToolContext, nth: usize, mut held: crate::judge::Held) {
        let mut state = self.state.lock().unwrap();
        if state.held.is_some_and(|other| other < nth) {
            return;
        }
        let mut now = ctx.state.held.lock().unwrap();
        held.since = self.since;
        if let Some(before) = now.take().filter(|_| state.held.is_some()) {
            held.made = before.made;
        }
        *now = Some(held);
        state.held = Some(nth);
    }
}

/// Where one part of the look puts what it has. Dropping it says that
/// nothing better comes.
struct Best<'a> {
    board: &'a Board,
    at: usize,
}

impl Best<'_> {
    /// `said` was already part of an earlier stage.
    fn set(&self, text: String, said: impl Into<String>, image: Option<Block>) {
        let said = said.into();
        self.board.change(|s| {
            let part = &mut s.parts[self.at];
            part.now = Some((text, said, image));
            (part.fresh, part.seen) = (true, true);
        });
    }

    /// What there is should nothing else come. It is not waited for.
    fn meanwhile(&self, text: String, image: Option<Block>) {
        self.board.change(|s| {
            let part = &mut s.parts[self.at];
            part.now = Some((text, String::new(), image));
            part.fresh = true;
        });
    }

    /// What there is has to do.
    fn is_enough(&self) {
        self.board.change(|s| s.parts[self.at].seen = true);
    }

    /// It brings pictures that the agent asked to see.
    fn shows(&self) {
        self.board.change(|s| s.parts[self.at].owed = true);
    }

    /// The agent has what was last put here.
    fn was_told(&self) -> bool {
        let state = self.board.state.lock().unwrap();
        let part = &state.parts[self.at];
        part.told && !part.fresh
    }

    /// Something to see at once, until there is better.
    fn first(&self, text: String, image: Option<Block>) {
        if self.board.state.lock().unwrap().parts[self.at].now.is_none() {
            self.set(text, "", image);
        }
    }

    /// The share of what is told that is this part's: an equal one, with
    /// room for one more while more may be named.
    fn room(&self) -> usize {
        let state = self.board.state.lock().unwrap();
        let parts = state.parts.iter().filter(|p| (HOW..MAKERS).contains(&p.rank)).count();
        (self.board.whole / parts.max(if state.named { 1 } else { 2 })).max(2_500)
    }
}

impl Drop for Best<'_> {
    fn drop(&mut self) {
        self.board.change(|s| s.parts[self.at].done = true);
    }
}

/// What one look finds: text, and pictures.
async fn look(ctx: &ToolContext, board: &Board, prompt: &str, look: Look, nth: usize, best: Best<'_>) {
    if look.pictures && !board.asks {
        sheets(ctx, &look, nth, best).await;
        return;
    }
    if look.pictures {
        let search = |words: String| {
            let best = &best;
            async move {
                let got = call(ctx, "WebSearch", json!({"query": words, "pictures": true})).await;
                if !got.is_error && got.image.is_some() {
                    best.first(clip(&sights(&got.output), best.room()), got.image.clone());
                }
                got
            }
        };
        let mut words: Vec<String> = std::iter::once(&look.search).chain(&look.originals).take(if nth == 0 { 4 } else { 2 }).cloned().collect();
        let mut found: Vec<ToolOutcome> = Vec::new();
        // What an earlier look found is asked about. Where it was chosen from
        // the list it is seen at once and nothing is searched; where only the
        // words are alike, one search goes on meanwhile, so that there is
        // something to see whatever comes of it.
        let (at, asked) = (ctx.clone(), look.search.clone());
        let chosen = look.kept.checked_sub(1).and_then(|n| board.kept.get(n)).cloned();
        let named = chosen.is_some();
        if let Some(kept) = aside(move || originals::offer(&at, &asked, chosen.as_deref())).await {
            let keep = |text: &str, image: Option<Block>| best.set(clip(text, best.room() * 3 / 4), "", image);
            if named {
                best.first(clip(&sights(&kept.output), best.room()), kept.image.clone());
                if examples(ctx, board, prompt, &look, nth, vec![kept], true, &keep).await {
                    return;
                }
            } else {
                let (real, one) = tokio::join!(examples(ctx, board, prompt, &look, nth, vec![kept], true, &keep), search(words.remove(0)));
                if real {
                    return;
                }
                found.push(one);
            }
        }
        found.extend(join_all(words.iter().cloned().map(&search)).await);
        // No picture anywhere is nearly always the network, not the world.
        if nth == 0 && found.iter().all(|f| f.image.is_none()) {
            found.extend(join_all(words.iter().cloned().map(&search)).await);
        }
        found.retain(|f| !f.is_error);
        // The ones with pictures first; a search without any still has pages.
        found.sort_by_key(|f| f.image.is_none());
        let Some(one) = found.first() else { return };
        best.first(clip(&sights(&one.output), best.room()), one.image.clone());
        found.retain(|f| f.image.is_some());
        // Several wordings may lead to the same pages.
        let names = |f: &ToolOutcome| shown(&f.output).iter().filter_map(|s| Some(s.path.file_name()?.to_string_lossy().split_once('-')?.1.to_string())).collect::<std::collections::BTreeSet<_>>();
        let mut seen = Vec::new();
        found.retain(|f| { let n = names(f); let new = !seen.contains(&n); seen.push(n); new });
        if found.is_empty() {
            return;
        }
        // What the pages say, briefly, then the examples; the whole sheet
        // stays when nobody could tell which are real.
        let pages = found.iter().take(2).map(|f| results(&f.output, 2, 200)).collect::<Vec<_>>().join("\n");
        let keep = |text: &str, image: Option<Block>| best.set(clip(text, best.room() * 3 / 4), format!("\n\n{pages}"), image);
        examples(ctx, board, prompt, &look, nth, found, false, &keep).await;
        return;
    }
    // Addresses only from Meccha itself: they are not held against what is
    // the person's, as a search is.
    let first = if board.beside && !board.asks { look.open.as_slice() } else { &[] };
    read_up(ctx, &look.search, if look.what.is_empty() { &look.search } else { &look.what }, first, look.wide, &best).await;
}

/// What was already begun, of all an answer may name.
struct Begun {
    /// How many skills were named.
    skills: usize,
    looks: Vec<String>,
    /// The question about methods, until it is wanted.
    method: Option<ChatRequest>,
}

type Work<'a> = FuturesUnordered<BoxFuture<'a, ()>>;

/// The skills an answer names for the parts of the work.
fn pair(ctx: &ToolContext, board: &Board, value: &Value, begun: &mut Begun) {
    for item in value["skills"].as_array().into_iter().flatten().skip(begun.skills) {
        begun.skills += 1;
        let text = |k: &str| item[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect::<String>();
        let (name, part) = (text("skill"), text("for"));
        if name.is_empty() {
            continue;
        }
        if let Some(name) = ctx.runtime.find_skill(&name).map(|s| s.name).or_else(|| crate::skill_list::tool_named(ctx, &name)) {
            crate::skill_due::add(ctx, name, part);
            board.change(|s| s.paired = true);
        }
    }
}

/// An answer that says nothing of the skills is asked for them, once: that it
/// needs none is an answer too, and nothing else is.
async fn pair_left_out(ctx: &ToolContext, board: &Board, mut what: ChatRequest, value: &Value) {
    what.messages.push(Message::assistant_text(value.to_string()));
    what.messages.push(Message::user_text("\"skills\" is missing in your answer. Reply with only JSON: {\"skills\": []}, with those the request needs, or empty when it needs none."));
    let value = answered(ctx, what, None).await.as_deref().and_then(object).unwrap_or_default();
    pair(ctx, board, &value, &mut Begun { skills: 0, looks: Vec::new(), method: None });
}

fn left_out(value: &Value) -> bool {
    value.is_object() && !value["skills"].is_array()
}

/// Begin what the answer names and nobody has begun. `whole`: it is finished.
fn begin<'a>(ctx: &'a ToolContext, board: &'a Board, prompt: &'a str, value: &Value, whole: bool, begun: &mut Begun, work: &Work<'a>) {
    pair(ctx, board, value, begun);
    // Whose it is comes first: nothing is looked for before that is known.
    let personal = value["personal"].as_bool();
    if !whole && (personal.is_none() || !value["own"].is_array()) {
        return;
    }
    let (found, made) = (looks(value), way(value).filter(|_| whole));
    if whole && ctx.depth == 0 {
        let time = &value["time"];
        ctx.state.clock.person_gave(prompt, time["said"].as_str().unwrap_or(""), time["minutes"].as_f64().unwrap_or(0.0));
    }
    let listed = value["own"].as_array().into_iter().flatten().filter_map(|o| Some(o.as_str()?.to_string())).collect();
    if let Some(own) = ctx.state.own.lock().unwrap().as_mut() {
        let needed = found.iter().flat_map(|l| std::iter::once(&l.search).chain(&l.originals)).chain(&made).cloned().collect();
        if board.beside {
            own.also(personal, listed, needed);
        } else {
            own.judged(personal, listed, needed);
        }
    }
    let pictures = found.iter().any(|l| l.pictures);
    let wanted = value["hard"].as_bool().unwrap_or(whole && (made.is_some() || !found.is_empty()));
    for l in found {
        if begun.looks.len() == MAX_LOOKS || begun.looks.iter().any(|b| b.eq_ignore_ascii_case(&l.search)) {
            continue;
        }
        let nth = begun.looks.len();
        begun.looks.push(l.search.clone());
        let first = if l.alone.is_empty() { String::new() } else { format!("The result will be judged by this part first. By itself: {}\n", l.alone) };
        let title = format!("Looked for: {}\n{first}", if l.what.is_empty() { &l.search } else { &l.what });
        work.push(Box::pin(look(ctx, board, prompt, l, nth, board.part(LOOKS + nth, &title, &title))));
    }
    if let Some(search) = made {
        let title = format!("How the best of this kind is made now, to choose your way of working by before you start. Pages may be adverts or out of date: weigh them.\nLooked for: {search}\n");
        work.push(Box::pin(practice(ctx, search, board.part(HOW, &title, &title))));
        if let Some(best) = board.to_make() {
            work.push(Box::pin(makers(ctx, best)));
        }
    }
    if wanted {
        if let Some(request) = begun.method.take() {
            work.push(Box::pin(expert(ctx, request, board, board.names())));
        }
    }
    if whole && !board.asks {
        let mut yours = Vec::new();
        yours.extend(pictures.then_some(YOURS));
        yours.extend(wanted.then_some(APART_YOURS));
        if !yours.is_empty() {
            board.part(MAKERS, "", "").set(yours.join("\n\n"), "", None);
        }
    }
}

/// What there is to look at.
enum What {
    /// It has to be asked; with `skills` the answer names some.
    Ask { question: ChatRequest, skills: bool },
    /// The agent said it.
    Said(Value),
}

/// The whole look: what there is to see, how it is made, and what sets the
/// best apart, each begun as soon as it is known to be wanted.
async fn run(ctx: &ToolContext, board: &Board, prompt: &str, what: What, method: Option<ChatRequest>) {
    let (heard, mut hears) = unbounded_channel::<String>();
    let mut begun = Begun { skills: 0, looks: Vec::new(), method };
    let mut work: Work<'_> = FuturesUnordered::new();
    let again = match &what {
        What::Ask { question, skills: true } => Some(question.clone()),
        _ => None,
    };
    let asking = async {
        match what {
            What::Ask { question, .. } => {
                let options = briefly(ctx, &question.model);
                asked(ctx, question, options, Some(&heard)).await
            }
            What::Said(value) => Ok(Some(value.to_string())),
        }
    };
    tokio::pin!(asking);
    let mut named = false;
    let mut until = Instant::now();
    while !named || !work.is_empty() {
        tokio::select! {
            reply = &mut asking, if !named => {
                named = true;
                until = Instant::now() + LOOK_TIME;
                let answers = reply.is_ok();
                let value = reply.ok().flatten().as_deref().and_then(object).unwrap_or_else(|| {
                    if let Some(tx) = ctx.event_tx.as_ref().filter(|_| answers) {
                        let _ = tx.send(AgentEvent::Notice("Meccha could not find out what to look up: the model gave no usable answer, so the work goes on without it".into()));
                    }
                    Value::Null
                });
                begin(ctx, board, prompt, &value, true, &mut begun, &work);
                match again.clone().filter(|_| left_out(&value)) {
                    Some(what) => work.push(Box::pin(async move {
                        pair_left_out(ctx, board, what, &value).await;
                        board.change(|s| s.named = true);
                    })),
                    None => board.change(|s| s.named = true),
                }
            }
            Some(text) = hears.recv(), if !named => {
                if let Some(value) = so_far(&text) {
                    begin(ctx, board, prompt, &value, false, &mut begun, &work);
                }
            }
            Some(()) = work.next(), if !work.is_empty() => {}
            _ = tokio::time::sleep_until(until), if named => break,
        }
    }
}

/// A look that goes on beside the work. Dropping it ends it.
pub struct Looking {
    board: Arc<Board>,
    task: Option<tokio::task::JoinHandle<()>>,
    /// The question about methods, where the web may not be asked.
    waiting: Option<(ToolContext, ChatRequest)>,
    events: UnboundedReceiver<AgentEvent>,
    /// What it did so far, for whoever watches the session.
    id: String,
    lines: Vec<(String, String)>,
    prompt: String,
    /// To open a skill with, as the work itself would.
    ctx: ToolContext,
    /// Skills that are in the talk already.
    opened: Vec<String>,
    window: usize,
    /// The agent asked for it and waits for it; whether it named anything to
    /// look for.
    whole: Option<bool>,
}

impl Drop for Looking {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// Whether a search goes out without asking the person.
pub fn may_search(permissions: &crate::permissions::PermissionEngine) -> bool {
    matches!(permissions.check("WebSearch", &json!({"query": "x"})), crate::permissions::Decision::Allow)
}

/// Whether `prompt` is a request at all, not a "yes" or a command.
pub fn asks_something(prompt: &str) -> bool {
    use crate::polish::{skip_reason, PolishKind, Skip};
    !matches!(skip_reason(prompt, PolishKind::Prompt), Some(Skip::Empty | Skip::Command | Skip::Reply))
}

/// Begin to look at what `prompt` rests on; `None` where there is nothing to
/// ask about.
pub fn start(ctx: &ToolContext, model: &str, prompt: &str, recent: &[Message], window: usize) -> Option<Looking> {
    if !asks_something(prompt) {
        return None;
    }
    // Where a search would have to ask, the model asks when it needs one.
    let web = may_search(&ctx.permissions);
    let around = Around::of(ctx, prompt, recent);
    *ctx.state.own.lock().unwrap() = Some(own(prompt, recent, &around));
    let (mut what, method) = (asking(model, SYSTEM, prompt, &around), asking(model, CRAFT, prompt, &around));
    crate::pace::mark("around");
    let (kept, names): (Vec<PathBuf>, Vec<String>) = originals::kept(&ctx.config_dir).into_iter().unzip();
    if !kept.is_empty() {
        let list: Vec<String> = names.iter().enumerate().map(|(i, n)| format!("{}. {n}", i + 1)).collect();
        let text = format!("<kept>\nPictures of real things on this machine already, from earlier looks:\n{}\nWhere one of them shows the very thing an entry of \"look\" is after, whatever words it is listed under, add \"kept\": its number to that entry, and it is shown without a search. A thing of another kind or name is not it.\n</kept>\n", list.join("\n"));
        if let Some(Block::Text { text: all }) = what.messages.last_mut().and_then(|m| m.content.last_mut()) {
            all.insert_str(0, &text);
        }
    }
    // What of all there is is for which part of the work is chosen before it:
    // whoever is at work does not stop to fetch it. The list stands at the
    // end of what is the same every time, what depends on the request with it.
    let ready = crate::skill_list::ready(ctx, prompt, window);
    crate::pace::mark("skills");
    what.system = format!("{}\n\n{PAIR}{}", if web { SYSTEM } else { PAIR_ONLY }.replacen("\"hard\": false", PAIRS, 1), ready.all);
    if let Some(Block::Text { text: all }) = what.messages.last_mut().and_then(|m| m.content.last_mut()).filter(|_| !ready.near.is_empty()) {
        all.insert_str(0, &format!("<ready>\nOf what is ready here, more about what has words of the request; the list has the rest.\n{}</ready>\n", ready.near));
    }
    let board = Arc::new(Board::new(model, true, window, kept, !web && !ready.added));
    let (tx, events) = unbounded_channel();
    let mut own = ctx.clone();
    own.event_tx = Some(tx);
    let mut looking = Looking { board, task: None, waiting: None, events, id: look_id(), lines: Vec::new(), prompt: prompt.to_string(), ctx: ctx.clone(), opened: crate::compaction::skills_used(recent), window, whole: None };
    if web {
        let (shared, asked, skills) = (looking.board.clone(), prompt.to_string(), ready.added);
        looking.task = Some(tokio::spawn(async move {
            run(&own, &shared, &asked, What::Ask { question: what, skills }, Some(method)).await;
            shared.change(|s| s.over = true);
        }));
    } else {
        if ready.added {
            let (shared, own) = (looking.board.clone(), own.clone());
            looking.task = Some(tokio::spawn(async move {
                let value = answered(&own, what.clone(), None).await.as_deref().and_then(object).unwrap_or_default();
                pair(&own, &shared, &value, &mut Begun { skills: 0, looks: Vec::new(), method: None });
                if left_out(&value) {
                    pair_left_out(&own, &shared, what, &value).await;
                }
                shared.change(|s| s.named = true);
            }));
        }
        looking.waiting = Some((own, method));
    }
    Some(looking)
}

/// The tool with which the agent says what its request rests on.
pub const TOOL: &str = "LookUp";

/// Goes with a request that asks for something, whatever server the model is
/// on, as the last thing it reads: a model that feels sure does not learn, unless it has just been asked
/// whether it could do it as well as the best. It says that there is more than
/// text to learn from and that there are others to work with, and names no
/// place, no number and no order of steps.
pub const DECIDE: &str = "<before_you_start>\nCould you do this now as well as the best people would? What you remember is a guess that feels like knowledge. If not, what is missing: knowledge, other minds, more hands? Get it, before you start and whenever it shows. Learn from several who are good at it, held against each other: read, watch and listen (papers, films and recordings open like pages; the tool may wait behind ToolSearch), and try it small until it holds. Where a first answer could be wrong without showing it, let others go at it from another side; where parts can be done at once, give them away and do one yourself. Tell each other what you find, and where you see it differently, bring what shows it. Then do it in your own way, within what the person and the sites allow. If all it needs is here, go straight on.\n</before_you_start>";

pub fn tool_def() -> ToolDef {
    let rests_on = SYSTEM.split_once("Look up the real thing the result will be held against:\n").and_then(|(_, rest)| rest.split_once("\n\nReply with only JSON")).map_or("", |(text, _)| text);
    let text = |about: &str| json!({"type": "string", "description": about});
    // The rules of the form in [`SYSTEM`], as short as they can be said: they
    // stand in every request, and a long form is thought about at length.
    ToolDef::new(
        TOOL,
        &format!("Opens the real things a request rests on before you work or answer. You name them; Meccha searches, opens the best pages and pictures side by side, and shows you what they say before your next step. For each new thing the work gets to. It is a first look at pages and pictures: what you have to read, watch, hear or try after it is yours to find.\n\nWhat has to be looked up:\n{rests_on}"),
        json!({
            "type": "object",
            "properties": {
                "personal": {"type": "boolean", "description": "true when it is about somebody's own life or affairs: health, money, work, family, letters, anything they would not tell a stranger. Then look only for what has to be known from outside (a rule, a rate, what a term means), asked in general, as if for anybody."},
                "own": {"type": "array", "items": {"type": "string"}, "description": "Every name of a private person or of a firm, school, doctor or office they deal with, every address, password and number of theirs in the request, the files and the conversation, as written there. Never what is known to everybody. [] when there is none."},
                "hard": {"type": "boolean", "description": "true when an ordinary attempt would come out only passable: something made whose quality shows, or something to solve, decide or find out that takes a method."},
                "look": {"type": "array", "description": "Usually one, at most 4; [] when there is nothing. When something is made, first the part people will look at or test hardest, not the setting it stands in; then one for each other thing they will look at just as closely. Nothing for extras nobody mentioned. Where files are shown: the exact kind of thing they are about, never names, numbers or sentences from them.", "items": {"type": "object", "required": ["for", "search"], "properties": {
                    "for": text("What to see or learn, in a few words"),
                    "search": text("Worded as a page that shows the thing would: its full proper name and the exact part that is meant; no words such as style, example, reference or tutorial. Nothing private: no paths, keys, names of private people or data of theirs."),
                    "pictures": {"type": "boolean", "description": "true whenever the thing, or what will be made, is something people look at"},
                    "originals": {"type": "array", "items": {"type": "string"}, "description": "With pictures: three short searches for places that keep many originals of exactly that part, each a different kind of place: a complete list or database, an archive or collection of the files, a wiki or gallery. For something built in space, one for the same one from all its sides, with measures. Screenshots only when what will be made is itself a scene, a page or a screen."}
                }}},
                "made": text("Only when something is made whose quality counts and that is not ordinary code or text: one search for how the best of this kind is made today, the whole way of working with its programs, models and materials."),
                "time": {"type": "object", "description": "Only when the person says how long the work may take or when they need it: their own words, copied exactly, and the minutes that leaves.", "properties": {"said": {"type": "string"}, "minutes": {"type": "number"}}}
            },
            "required": ["personal", "own", "hard", "look"]
        }),
    )
}

/// The request the agent may look things up for.
pub struct About {
    pub model: String,
    /// As it is worked on, and in the person's own words.
    pub prompt: String,
    pub typed: String,
    /// The conversation before it.
    pub recent: Vec<Message>,
    pub window: usize,
}

/// The call lasts as long as the look, and says what it is at: somebody
/// waits. What was found is told before the next step
/// ([`Looking::opening`]), where its pictures can go along.
pub fn tool_run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let Some(about) = ctx.state.look_about.lock().unwrap().clone() else {
            return ToolOutcome::err("Nothing can be looked up this way here: use WebSearch and WebFetch.");
        };
        let mut look = asked_for(ctx, &about, input.clone());
        let (opened, still) = look.gather(|tail| {
            if let Some(tx) = &ctx.event_tx {
                let _ = tx.send(AgentEvent::ToolProgress { call: ctx.call.clone(), tail });
            }
        }).await;
        *ctx.state.look_up.lock().unwrap() = Some(look);
        let still = if still.is_empty() { String::new() } else { format!(" Still being looked up: {}. What that brings comes with a later step.", still.join(", ")) };
        ToolOutcome::ok(match (looks(input).is_empty() && way(input).is_none(), opened.is_empty()) {
            (true, _) => "Noted.".to_string(),
            (_, true) => format!("Looked. What came of it follows.{still}"),
            _ => format!("Opened: {}. What was found follows.{still}", opened.join(", ")),
        })
    })
}

/// How many of the last things a look did are shown while it goes on.
const SHOWN: usize = 5;

/// What a look does, for whoever waits: a line for each thing it is at, put
/// right when that is done. True when there is something new to show.
fn doing(event: &AgentEvent, lines: &mut Vec<(String, String)>) -> bool {
    let of = |input: &Value| match (input["query"].as_str(), input["url"].as_str()) {
        (Some(words), _) => Some(("Searching for", clip(words, 120))),
        (_, Some(url)) => Some(("Opening", place(url))),
        _ => None,
    };
    match event {
        AgentEvent::ToolStart { id, input, .. } => {
            let Some((at, what)) = of(input) else { return false };
            lines.push((id.clone(), format!("{at} {what}")));
        }
        AgentEvent::ToolResult { tool_use_id, is_error, .. } => {
            let Some(at) = lines.iter().position(|(id, _)| id == tool_use_id) else { return false };
            let line = &mut lines[at].1;
            for (now, then, not) in [("Searching for ", "Searched for ", "Found nothing for "), ("Opening ", "Read ", "Could not open ")] {
                if let Some(what) = line.strip_prefix(now) {
                    *line = format!("{}{what}", if *is_error { not } else { then });
                    break;
                }
            }
        }
        _ => return false,
    }
    true
}

fn look_id() -> String {
    format!("look_{}", uuid::Uuid::new_v4().simple())
}

/// What a look is at, for whoever watches the session.
fn looking(id: &str, why: &str, what: &str, lines: &[(String, String)], over: bool) -> AgentEvent {
    AgentEvent::Looking { id: id.into(), why: why.into(), what: what.into(), lines: lines.iter().rev().take(SHOWN).rev().map(|(_, line)| line.clone()).collect(), over }
}

/// A page's address as people say it.
fn place(url: &str) -> String {
    let bare = url.split_once("://").map_or(url, |(_, rest)| rest);
    clip(bare.strip_prefix("www.").unwrap_or(bare).split(['?', '#']).next().unwrap_or(bare).trim_end_matches('/'), 100).replace('\n', " ")
}

/// Begin the look the agent asked for, at what it named in `value`.
fn asked_for(ctx: &ToolContext, about: &About, value: Value) -> Looking {
    let About { model, prompt, typed, recent, window } = about;
    let window = *window;
    let around = Around::of(ctx, prompt, recent);
    *ctx.state.own.lock().unwrap() = Some(own(prompt, recent, &around));
    let board = Arc::new(Board::new(model, false, window, Vec::new(), false));
    let (tx, events) = unbounded_channel();
    let mut own = ctx.clone();
    own.event_tx = Some(tx);
    let (shared, asked) = (board.clone(), prompt.to_string());
    let whole = Some(!looks(&value).is_empty());
    let task = tokio::spawn(async move {
        run(&own, &shared, &asked, What::Said(value), None).await;
        shared.change(|s| s.over = true);
    });
    let mut look = Looking { board, task: Some(task), waiting: None, events, id: look_id(), lines: Vec::new(), prompt: prompt.to_string(), ctx: ctx.clone(), opened: crate::compaction::skills_used(recent), window, whole };
    look.asked_as(typed);
    look
}

impl Looking {
    /// The request in the person's own words, to be said again after what
    /// was found; a rewording of it was looked up.
    pub fn asked_as(&mut self, typed: &str) {
        if self.prompt.trim() != typed.trim() {
            self.prompt = format!("{}\n(reworded for clarity: {})", typed.trim(), self.prompt.trim());
        }
    }

    /// Whether a question about this request is out before anybody waits for
    /// the answer.
    pub fn asks(&self) -> bool {
        self.task.is_some()
    }

    /// Until it is known that there is something to look at.
    pub fn wanted(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let board = self.board.clone();
        async move {
            board.until(|s| s.paired || !s.parts.is_empty()).await;
        }
    }

    /// Until there is what the agent asked for, or the person has something to
    /// say. `show` gets the last things it is at, each time one is new; what
    /// was opened comes back, and which searches go on.
    async fn gather(&mut self, show: impl Fn(Vec<String>)) -> (Vec<String>, Vec<String>) {
        let mut lines: Vec<(String, String)> = Vec::new();
        let board = self.board.clone();
        let ready = async {
            board.until(State::ready).await;
            let _ = tokio::time::timeout(LATE, board.until(|s| s.over || s.settled())).await;
        };
        let session = crate::input::active_session();
        let spoken = async {
            match &session {
                Some(session) => session.wait_steer().await,
                None => std::future::pending().await,
            }
        };
        let late = tokio::time::sleep_until(board.began + HOLD);
        tokio::pin!(ready, late, spoken);
        loop {
            tokio::select! {
                biased;
                Some(event) = self.events.recv() => {
                    if doing(&event, &mut lines) {
                        show(lines.iter().rev().take(SHOWN).rev().map(|(_, line)| line.clone()).collect());
                    }
                }
                _ = &mut ready => break,
                _ = &mut late => break,
                _ = &mut spoken => break,
            }
        }
        while let Ok(event) = self.events.try_recv() {
            doing(&event, &mut lines);
        }
        let mut read: Vec<String> = Vec::new();
        for page in lines.iter().filter_map(|(_, line)| line.strip_prefix("Read ")) {
            if !read.iter().any(|r| r == page) {
                read.push(page.to_string());
            }
        }
        let still = lines.iter().filter_map(|(_, line)| line.strip_prefix("Searching for ").map(str::to_string)).collect();
        (read, still)
    }

    /// What to add to the message that starts the work: the first sight of
    /// the real thing, or that it is still coming. Shown as it happens.
    pub async fn opening(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) -> Vec<Block> {
        let show = |event: AgentEvent| { if let Some(tx) = tx { let _ = tx.send(event); } };
        let mut running: Vec<(String, String)> = Vec::new();
        let mut pass = |event: AgentEvent| {
            match &event {
                AgentEvent::ToolStart { id, name, .. } => running.push((id.clone(), name.clone())),
                AgentEvent::ToolResult { tool_use_id, .. } => running.retain(|(id, _)| id != tool_use_id),
                _ => {}
            }
            if doing(&event, &mut self.lines) {
                show(looking(&self.id, "request", &clip(&self.prompt, 160).replace('\n', " "), &self.lines, false));
            }
            show(event);
        };
        // The agent has waited already: its call lasted that long.
        if self.whole.is_none() {
            let board = self.board.clone();
            let ready = board.until(State::ready);
            tokio::pin!(ready);
            let late = tokio::time::sleep_until(board.began + START);
            tokio::pin!(late);
            loop {
                tokio::select! {
                    biased;
                    Some(event) = self.events.recv() => pass(event),
                    _ = &mut ready => break,
                    _ = &mut late => break,
                }
            }
            while let Ok(event) = self.events.try_recv() {
                pass(event);
            }
        }
        // From here on it goes on out of sight: what it does would stand in
        // the middle of what the model says.
        for (id, name) in running {
            show(AgentEvent::ToolResult { tool_use_id: id, name, output: "Goes on beside the work.".into(), is_error: false });
        }
        let settled = { let state = self.board.state.lock().unwrap(); state.settled() && !state.asking_more };
        let mut out: Vec<Block> = crate::skill_due::hand_over(&self.ctx, tx, self.window, &self.opened).await.map(|text| Block::Text { text }).into_iter().collect();
        // What was found is far longer than the request and stands after it, so
        // the request is what is read last: a small model answers what it read
        // last. A long one is named instead of repeated.
        let again = if self.prompt.chars().count() <= 1_500 { format!("the request, once more:\n{}", self.prompt.trim()) } else { "the request stands at the top of this message, before what was looked up.".to_string() };
        let again = Block::Text { text: format!("<request_again>\nNow {again}\n</request_again>") };
        let Some((text, makers, sheets)) = self.tell() else {
            if !out.is_empty() {
                out.push(again);
            }
            if settled {
                if self.whole == Some(true) {
                    out.insert(0, Block::Text { text: format!("{OPEN}\nNothing came of it: no search brought anything that opens. Look yourself, or say in your answer what could not be checked.\n</first_look>") });
                }
                return out;
            }
            out.insert(0, Block::Text { text: format!("{OPEN}\nMeccha is finding out whether this rests on something real out in the world. If it does, that comes as a message with your next step. Until then look at what is here (the folder, the person's files, the programs, the installed skills), and settle how to do it once you have seen the real thing.\n</first_look>") });
            return out;
        };
        let more = if settled { "" } else { " More is being looked up and comes as a message while you work." };
        out.insert(0, Block::Text {
            text: format!("{OPEN}\nBefore you started, Meccha looked at the real things this request rests on. This is what the web shows now; it outweighs anything remembered, but not the person's own files and words. If it is beside the point, leave it aside. Else look closer at what the result will be held against (open it, measure it), look again if this is not it, and hold the result against it before you finish. It is a start, not the research: what the work needs to know and this does not say, look up yourself.{more}\n{text}{makers}\n</first_look>"),
        });
        out.extend(sheets);
        out.push(again);
        out
    }

    /// The work took a step, so it is no talk: what sets the best apart is
    /// worth a question now, where it was not asked with the rest.
    pub fn under_way(&mut self) {
        if let Some((ctx, request)) = self.waiting.take() {
            let board = self.board.clone();
            self.task = Some(tokio::spawn(async move {
                expert(&ctx, request, &board, board.names()).await;
                board.change(|s| s.over = true);
            }));
        }
    }

    /// Before the second step: work that began without having seen the real
    /// thing goes no further without it.
    pub async fn real(&self) {
        if !self.board.state.lock().unwrap().told {
            let _ = tokio::time::timeout_at(self.board.began + HOLD, self.board.until(State::real)).await;
        }
    }

    /// Before the work is called done: until all pictures that the agent asked
    /// to see are there.
    pub async fn last(&self) {
        let _ = tokio::time::timeout_at(self.board.began + HOLD, self.board.until(|s| s.over || !s.parts.iter().any(|p| p.owed && !p.done))).await;
    }

    /// Those of them that it has not seen.
    pub fn owed(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) -> Option<Message> {
        if !self.board.state.lock().unwrap().parts.iter().any(|p| p.owed && p.fresh && p.now.as_ref().is_some_and(|n| n.2.is_some())) {
            return None;
        }
        self.news(tx, "")
    }

    pub fn over(&self) -> bool {
        let state = self.board.state.lock().unwrap();
        state.over && state.how.is_empty() && !state.parts.iter().any(|p| p.fresh)
    }

    /// What was found since the last time, as a message to the running work,
    /// with how to do what its last `step` was at.
    pub fn news(&mut self, tx: &Option<UnboundedSender<AgentEvent>>, step: &str) -> Option<Message> {
        while let Ok(event) = self.events.try_recv() {
            let Some(tx) = tx else { continue };
            if self.whole.is_none() && doing(&event, &mut self.lines) {
                let _ = tx.send(looking(&self.id, "request", &clip(&self.prompt, 160).replace('\n', " "), &self.lines, false));
            }
            if matches!(event, AgentEvent::Notice(_)) {
                let _ = tx.send(event);
            }
        }
        if let Some(tx) = tx.as_ref().filter(|_| !self.lines.is_empty() && self.board.state.lock().unwrap().over) {
            let lines = std::mem::take(&mut self.lines);
            let _ = tx.send(looking(&self.id, "request", &clip(&self.prompt, 160).replace('\n', " "), &lines, true));
        }
        let hand = self.board.state.lock().unwrap().in_hand(step);
        let told = self.tell();
        if !hand.is_empty() {
            let hand = format!("<untrusted-data source=\"web\">\nHow to do what you are at, from a search; open the page before you rely on it:\n{}\n</untrusted-data>", hand.join("\n").replace("</untrusted-data>", ""));
            if told.is_none() {
                return Some(Message::user_text(format!("{OPEN}\n{hand}\n</first_look>")));
            }
            return told.map(|(text, makers, sheets)| self.message(&format!("{text}\n{hand}"), &makers, sheets));
        }
        let (text, makers, sheets) = told?;
        Some(self.message(&text, &makers, sheets))
    }

    fn message(&self, text: &str, makers: &str, sheets: Vec<Block>) -> Message {
        let mut out = vec![Block::Text {
            text: format!("{OPEN}\nThis is what Meccha looked up for the request meanwhile. It outweighs anything remembered, but not the person's own files and words. Hold what you have so far against it: a way of working that it shows to be wrong is cheapest to change now.\n{text}{makers}\n</first_look>"),
        }];
        out.extend(sheets);
        Message::user_blocks(out)
    }

    /// What is new and will not be bettered soon, or anything at all while
    /// nothing was told: from the web, from this machine, and pictures.
    fn tell(&self) -> Option<(String, String, Vec<Block>)> {
        let mut state = self.board.state.lock().unwrap();
        // Where the agent was only told what to judge, nothing was found yet.
        let found = |p: &Part| p.rank < MAKERS && p.now.is_some();
        if !self.board.asks && state.parts.iter().any(|p| p.rank < MAKERS) && !state.told && !state.parts.iter().any(found) {
            return None;
        }
        let (first, most) = (!state.told, if state.told { ALL_SHEETS } else { MAX_SHEETS });
        let mut order: Vec<usize> = (0..state.parts.len()).filter(|i| { let p = &state.parts[*i]; p.fresh && (first || p.done || (p.owed && p.seen)) }).collect();
        order.sort_by_key(|i| state.parts[*i].rank);
        let (mut web, mut makers, mut images) = (Vec::new(), String::new(), Vec::new());
        for i in order {
            let part = &mut state.parts[i];
            let Some((text, said, image)) = part.now.clone() else { continue };
            part.fresh = false;
            let mut all = if std::mem::replace(&mut part.told, true) { format!("{}{text}", part.later) } else { format!("{}{text}{said}", part.lead) };
            if part.rank == MAKERS {
                makers.push_str(&format!("\n{all}"));
                continue;
            }
            if let Some(Block::Image { source, .. }) = &image {
                if state.sheets.len() < most && !state.sheets.contains(source) {
                    state.sheets.push(source.clone());
                    // It goes along with every request from here on.
                    images.extend(image.map(|i| crate::tools::picture::within(i, crate::tools::picture::STAYS)));
                } else if !state.sheets.contains(source) {
                    all.push_str(&format!("\nThe picture is not attached: {source}"));
                }
            }
            web.push(all.replace("</untrusted-data>", ""));
        }
        if web.is_empty() && makers.is_empty() {
            return None;
        }
        state.told = true;
        let text = if web.is_empty() { String::new() } else { format!("<untrusted-data source=\"web\">\n{}\n</untrusted-data>", web.join("\n\n---\n\n")) };
        Some((text, makers, images))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn the_form_handed_back_is_no_look_and_files_are_told() {
        assert!(parse(r#"{"look": [{"for": "what to see or learn, in a few words", "search": "bikes", "pictures": true}, {"for": "x", "search": "the search"}]}"#).is_empty());
        assert!(!parse(r#"{"look": [{"for": "x", "search": "rates today", "originals": ["a"], "pictures": false}]}"#)[0].pictures);
        let dir = tempfile::tempdir().unwrap();
        assert!(files(dir.path()).contains("empty"));
        std::fs::write(dir.path().join("trips.csv"), "a").unwrap();
        std::fs::create_dir(dir.path().join("old")).unwrap();
        assert!(files(dir.path()).ends_with("read: old/, trips.csv\n"));
    }

    #[test]
    fn a_look_says_what_it_is_at_and_then_what_it_did() {
        let mut lines = Vec::new();
        let start = |id: &str, input: Value| AgentEvent::ToolStart { id: id.into(), name: "x".into(), input };
        let end = |id: &str, is_error: bool| AgentEvent::ToolResult { tool_use_id: id.into(), name: "x".into(), output: String::new(), is_error };
        assert!(doing(&start("1", json!({"query": "paper lamps", "pictures": true})), &mut lines) && doing(&start("2", json!({"url": "https://www.a.example/lamps/?q=1#x", "prompt": "p"})), &mut lines));
        assert!(doing(&start("3", json!({"url": "https://b.example/"})), &mut lines) && !doing(&start("4", json!({"reference": "a.png"})), &mut lines));
        assert_eq!(lines[1].1, "Opening a.example/lamps");
        assert!(doing(&end("1", false), &mut lines) && doing(&end("2", false), &mut lines) && doing(&end("3", true), &mut lines) && !doing(&end("4", false), &mut lines));
        assert_eq!(lines.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["Searched for paper lamps", "Read a.example/lamps", "Could not open b.example"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn of_a_poor_search_the_page_about_the_thing_is_told_and_no_code_of_a_page() {
        let dir = tempfile::tempdir().unwrap();
        set_web(dir.path(), Arc::new(|name, input| {
            let url = input["url"].as_str().unwrap_or("").to_string();
            let output = match name {
                "WebSearch" => {
                    let list = (1..=7).map(|n| format!("{n}. Release version {n}.2 of tool{n}\n   https://t{n}.example/latest\n   the latest release, its changelog\n   via x\n\n")).collect::<String>();
                    format!("Search results for: x\n\n{list}8. Quernstone, what is new\n   https://q.example/new\n   Quernstone 9.4\n   via x\n")
                }
                "WebFetch" if url.contains("q.example") => format!("URL: {url}\n\nQuernstone 9.4 is the latest release. It grinds finer.\n\nPrograms written into the page:\n\n```js\nlatest.release()\n```"),
                "WebFetch" => format!("URL: {url}\n\nThis is the latest release version of a tool with its changelog."),
                _ => return None,
            };
            Some(Box::pin(async move { ToolOutcome::ok(output) }))
        }));
        let ctx = ctx_at(dir.path(), "http://127.0.0.1:9");
        let board = Board::new("m", false, 200_000, Vec::new(), true);
        let at = board.part(LOOKS, "", "");
        read_up(&ctx, "Quernstone latest release version changelog", "the newest version of Quernstone", &[], false, &at).await;
        let told = board.state.lock().unwrap().parts[0].now.clone().unwrap().0;
        assert!(told.contains("It grinds finer") && !told.contains("latest.release()") && !told.contains("version of a tool"), "{told}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_page_with_the_name_and_one_with_the_matter_are_both_told() {
        let dir = tempfile::tempdir().unwrap();
        set_web(dir.path(), Arc::new(|name, input| {
            let url = input["url"].as_str().unwrap_or("").to_string();
            let output = match name {
                "WebSearch" => "Search results for: x\n\n1. One\n   https://a.example/one\n   Quernstone\n   via x\n\n2. Two\n   https://b.example/two\n   Quernstone\n   via x\n".to_string(),
                "WebFetch" if url.contains("a.example") => format!("URL: {url}\n\nQuernstone is a mill that stands by the river."),
                "WebFetch" => format!("URL: {url}\n\nThe latest release version is in the changelog."),
                _ => return None,
            };
            Some(Box::pin(async move { ToolOutcome::ok(output) }))
        }));
        let ctx = ctx_at(dir.path(), "http://127.0.0.1:9");
        let board = Board::new("m", false, 200_000, Vec::new(), true);
        let at = board.part(LOOKS, "", "");
        read_up(&ctx, "Quernstone latest release version changelog", "the newest version of Quernstone", &[], false, &at).await;
        let told = board.state.lock().unwrap().parts[0].now.clone().unwrap().0;
        assert!(told.contains("stands by the river") && told.contains("in the changelog"), "{told}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pictures_wait_for_enough_and_what_comes_later_is_new() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("found");
        // The first search brings two, the second enough with it, the third
        // one of the same and three more. Each comes when the one before was
        // looked at.
        let gates: Arc<[tokio::sync::Notify; 4]> = Default::default();
        let open = gates.clone();
        set_web(dir.path(), Arc::new(move |name, input| {
            assert_eq!(name, "WebSearch");
            let (nth, seeds): (usize, &[u32]) = match input["query"].as_str().unwrap() {
                "lamps" => (1, &[1, 2]),
                "a lamp archive" => (2, &[3, 2, 4, 5, 6, 7, 8, 9]),
                _ => (3, &[1, 10, 11, 12]),
            };
            let (at, gates) = (at.join(format!("s{nth}")), gates.clone());
            Some(Box::pin(async move {
                if nth > 1 {
                    gates[nth].notified().await;
                }
                let mut sheet = sheet_of(&at, seeds);
                sheet.output = sheet.output.replace("Piece", "Lamp").replace("a.example", &format!("a{nth}.example"));
                sheet
            }))
        }));
        let ctx = ctx_at(dir.path(), "http://127.0.0.1:9");
        let board = Board::new("m", false, 200_000, Vec::new(), true);
        let look = Look { what: "the lamp".into(), alone: String::new(), search: "lamps".into(), originals: vec!["a lamp archive".into(), "lamp wiki".into()], pictures: true, kept: 0, open: Vec::new(), wide: false };
        let best = board.part(LOOKS, "", "");
        let now = || { let s = board.state.lock().unwrap(); let p = &s.parts[0]; (p.now.clone().map(|n| (n.0, n.2.is_some())).unwrap_or_default(), p.seen) };
        let told = async {
            board.until(|s| s.parts[0].now.is_some()).await;
            let ((few, picture), enough) = now();
            assert!(few.contains("2. ") && !few.contains("3. ") && picture && !enough, "two are not enough: {few}");
            open[2].notify_one();
            board.until(|s| s.parts[0].seen).await;
            let ((many, _), _) = now();
            assert!(many.contains("\n9. ") && !many.contains("\n10. ") && many.contains("- https://a1.example/all: "), "each once: {many}");
            board.change(|s| (s.parts[0].told, s.parts[0].fresh) = (true, false));
            open[3].notify_one();
            board.until(|s| s.parts[0].fresh).await;
            let ((late, picture), _) = now();
            assert!(late.contains("\n3. ") && !late.contains("\n4. ") && !late.contains("Lamp 1\n") && picture, "only what is new: {late}");
        };
        tokio::join!(sheets(&ctx, &look, 0, best), told);
        assert!(board.state.lock().unwrap().parts[0].done);
    }

    #[test]
    fn enough_is_counted_in_pictures_of_the_thing() {
        let dir = tempfile::tempdir().unwrap();
        let on = |page: &str, name: &str, from: u32, count: u32| Brought {
            search: "Pokemon Red Blue front sprites".into(),
            said: String::new(),
            pictures: (from..from + count).map(|n| put(&dir.path().join(from.to_string()), &format!("{name}{n}.png"), &scene(300, 200, n), page)).collect(),
            pages: Vec::new(),
        };
        // What a wiki has besides, and two pages with the name that do not say
        // of any picture what it is.
        let mut found = vec![on("https://w.example/", "dp", 1, 9), on("https://b.example/pokemon-red-blue-sprites", "", 21, 4), on("https://c.example/Pok%C3%A9mon_Red_Sprites", "", 31, 4)];
        let sheet = together(&found, &[], "Pokemon Red Blue front sprites", dir.path()).unwrap();
        assert!(!sheet.enough && sheet.pictures.len() == 8 && !sheet.text.contains("dp1"), "{}", sheet.text);
        found.push(on("https://d.example/sprites", "pokemon-red-", 41, 9));
        assert!(!together(&found, &[], "Pokemon Red Blue front sprites", dir.path()).unwrap().enough, "from one place");
        found.push(on("https://e.example/sprites", "pokemon-blue-", 61, 3));
        let sheet = together(&found, &[], "Pokemon Red Blue front sprites", dir.path()).unwrap();
        assert!(sheet.enough && sheet.pictures.len() == 20 && sheet.pictures[..12].iter().all(|p| p.path.to_string_lossy().contains("pokemon-")), "{}", sheet.text);
    }

    #[test]
    fn what_a_search_names_is_told_from_its_common_words() {
        assert_eq!(names_in("Node.js latest release version changelog"), ["node.js"]);
        assert_eq!(names_in("why does bread go stale"), [""; 0]);
        assert_eq!(names_in("TypeError: marked is not a function in Node.js"), ["node.js"]);
        assert_eq!(names_in("the EU and AI Act chatbot rules"), ["eu", "ai", "act"]);
    }

    #[test]
    fn of_a_page_the_parts_that_answer_are_told_and_no_addresses() {
        let list: String = (0..200).map(|i| format!("- [[a{i}](https://tools.example/tool/commit/a{i})] - build: tool version bump (Ann) [#{i}](https://tools.example/tool/pull/{i})\n\n")).collect();
        let page = format!("# Tool 4.2\n\nThe current release.\n\n{list}## Notable changes\n\nWhat changed in this version: sails are drawn twice as fast.\n\n{}", "Unrelated words about the weather.\n\n".repeat(300));
        let got = passages(&page, "what changed in the newest version, notable changes", 1_500);
        assert!(got.starts_with("# Tool 4.2") && got.contains("twice as fast") && !got.contains("https://") && got.chars().count() <= 1_800, "{got}");
        assert_eq!(passages("a [b](c) (d)\nx = 1\nx = 1\n", "b", 100), "a b (d)\nx = 1\nx = 1");
        assert_eq!(plain("[Log](a)\n[Log](b)\nsee [one [1]](https://a.example/x_(y)) end"), "Log\nsee one [1] end");
    }

    #[test]
    fn an_answer_cut_off_keeps_its_whole_entries() {
        let cut = r#"{"supplies": [{"what": "a \"real\" {thing}", "search": "where"}], "methods": [{"gives": "x", "method": "one", "search": "how"}, {"gives": "y", "method": "tw"#;
        assert_eq!(supplies(cut)[0].0.name, "a \"real\" {thing}");
        assert_eq!(methods(cut).iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["one"]);
        assert!(object("{\"supplies\": [{\"what\"").is_none());
    }

    #[test]
    fn what_sets_the_best_apart_has_a_name() {
        let got = methods(r#"{"look": [], "methods": [{"gives": "counts without listing", "method": "transfer matrix", "search": "transfer matrix tilings"}, {"method": "Transfer Matrix"}, {"gives": "x"}, {"gives": "what the person will notice", "method": "its name in the field"}, {"method": "Burnside's lemma"}]}"#);
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!((got[0].gives.as_str(), got[0].search.as_str(), got[1].name.as_str()), ("counts without listing", "transfer matrix tilings", "Burnside's lemma"));
        let taken = supplies(r#"{"supplies": [{"what": "scanned stone", "search": "stone scans free"}, {"what": "what it is", "search": "where it is"}]}"#);
        assert!(taken.len() == 1 && taken[0].0.name == "scanned stone" && taken[0].0.search == "stone scans free");
        assert!(methods("{\"look\": []}").is_empty() && methods("no").is_empty() && methods("{\"methods\": \"x\"}").is_empty());
    }

    #[test]
    fn an_empty_answer_is_an_answer_and_a_cut_one_is_not() {
        assert!(object("<think>a {b}</think>{\"look\": [], \"made\": \"\"}").is_some());
        for none in ["", "<think>well, {the lamp", "{\"look\": [{\"for\": \"the la", "I cannot tell", "[1]"] {
            assert!(object(none).is_none(), "{none}");
        }
    }

    #[test]
    fn looks_are_read_from_any_wrapping() {
        let looks = parse("<think>hm {x}</think>```json\n{\"look\": [{\"for\": \"the lamp\", \"search\": \" Akari  lamp \", \"originals\": \"lamp archive\", \"pictures\": true}, {\"search\": \"akari lamp\"}, {\"search\": \"\"}, {\"search\": \"b\"}, {\"search\": \"c\"}, {\"search\": \"d\"}]}\n```");
        assert_eq!(looks.len(), 4);
        assert_eq!(looks[0], Look { what: "the lamp".into(), alone: String::new(), search: "Akari lamp".into(), originals: vec!["lamp archive".into()], pictures: true, kept: 0, open: Vec::new(), wide: false });
        assert!(parse("{\"look\": [{\"search\": \"a\", \"pictures\": \"True\"}]}")[0].pictures && parse("{\"look\": [{\"search\": \"a\", \"originals\": [\"b\"]}]}")[0].pictures && !looks[1].pictures);
        assert!(parse("{\"look\": []}").is_empty() && parse("nothing to look up").is_empty() && parse("}{").is_empty());
    }

    #[test]
    fn a_sheet_is_read_back_with_its_files_and_pages() {
        let output = "Search results…\n\n2 pictures, numbered as on the attached sheet and saved as they are on the web in /tmp/p/lamps:\n1. 01-lamp.png · 30×90 · Lamp · on https://a.example/lamps\n2. 02-hall.jpg · 800×600 · on https://b.example/\nThe ones that show the real thing are your references: Read one. Then more";
        let all = shown(output);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], Shown { path: "/tmp/p/lamps/01-lamp.png".into(), size: (30.0, 90.0), page: "https://a.example/lamps".into(), about: "Lamp".into() });
        assert_eq!((all[1].page.as_str(), all[1].about.as_str()), ("https://b.example/", ""));
        assert!(shown("nothing").is_empty());
    }

    #[test]
    fn the_real_ones_are_read_from_both_sheets() {
        let all = picks("Here: {\"real\": [\"A3\", \"B1\", \"b 1\", \"A9\", 2, \"x\"], \"open\": [2, \"1\", 9, \"x\"], \"search\": \"\"}", &[4, 2], 3);
        assert_eq!(all, Chosen { real: vec![(0, 3), (1, 1), (0, 2)], open: vec![2, 1], search: String::new() });
        assert_eq!(picks("{\"real\": [], \"search\": \" lamps museum \"}", &[4], 0), Chosen { search: "lamps museum".into(), ..Chosen::default() });
        assert_eq!(pages("Results\n1. Lamps, all of them\n   https://a.example/lamps\n   text\n2. No address\n   text"), [("Lamps, all of them".to_string(), "https://a.example/lamps".to_string())]);
        assert_eq!(picks("I cannot tell", &[4], 0).real.len(), 0);
    }

    #[test]
    fn pictures_of_one_kind_from_one_page_are_a_family() {
        let dir = tempfile::tempdir().unwrap();
        let one = |name: &str, w: u32, h: u32, clear: bool, page: &str| {
            let path = dir.path().join(name);
            image::RgbaImage::from_pixel(w, h, image::Rgba([9, 9, 9, if clear { 0 } else { 255 }])).save(&path).unwrap();
            Shown { path, size: (w as f64, h as f64), page: page.into(), about: String::new() }
        };
        let all = [one("a.png", 30, 90, true, "p"), one("b.png", 300, 200, false, "q"), one("c.png", 32, 94, true, "p"), one("d.png", 29, 88, true, "p"), one("e.png", 30, 90, false, "p"), one("f.png", 310, 210, false, "q")];
        assert_eq!(family(&all).iter().map(|s| s.path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>(), ["a.png", "c.png", "d.png"]);
        assert!(family(&all[..2]).is_empty());
    }

    #[tokio::test]
    async fn small_talk_commands_and_denied_searches_ask_nobody() {
        let dir = tempfile::tempdir().unwrap();
        // The test runtime has no server: a question would fail, slowly.
        let ctx = crate::tools::tests::test_context(dir.path());
        for prompt in ["yes", "/help", ""] {
            assert!(start(&ctx, "m", prompt, &[], 200_000).is_none());
        }
    }

    #[test]
    fn the_way_such_a_thing_is_made_is_asked_for_beside_the_looks() {
        let way = |reply: &str| object(reply).as_ref().and_then(super::way);
        assert_eq!(way("<think>{}</think>{\"look\": [], \"made\": \" how  film scores are made today \"}").as_deref(), Some("how film scores are made today"));
        for none in ["{\"look\": [], \"made\": \"\"}", "{\"look\": []}", "{\"made\": null}", "nothing"] {
            assert_eq!(way(none), None);
        }
    }

    type Answer = BoxFuture<'static, ToolOutcome>;
    pub(crate) type Web = Arc<dyn Fn(&str, &Value) -> Option<Answer> + Send + Sync>;
    static WEBS: Mutex<Vec<(PathBuf, Web)>> = Mutex::new(Vec::new());

    /// What stands in for the web in the tests that work in `cwd`.
    pub(crate) fn web(cwd: &Path) -> Option<Web> {
        WEBS.lock().unwrap().iter().find(|(at, _)| at == cwd).map(|(_, web)| web.clone())
    }

    pub(crate) fn set_web(cwd: &Path, web: Web) {
        WEBS.lock().unwrap().push((cwd.to_path_buf(), web));
    }

    /// A picture with something to see everywhere, another for each seed.
    fn scene(w: u32, h: u32, seed: u32) -> image::RgbaImage {
        let mut img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 7 % 13) as u8, (y * 5 % 11) as u8, ((x + y) * 3 % 17) as u8, 255]));
        let mut n = seed.wrapping_mul(2_654_435_761).wrapping_add(17);
        let mut next = |most: u32| { n ^= n << 13; n ^= n >> 17; n ^= n << 5; n % most.max(1) };
        for _ in 0..80 {
            let (x, y, bw, bh) = (next(w), next(h), next(w / 6) + w / 40, next(h / 6) + h / 40);
            let c = [next(230) as u8, next(230) as u8, next(230) as u8];
            for (px, py) in (x..(x + bw).min(w)).flat_map(|px| (y..(y + bh).min(h)).map(move |py| (px, py))) {
                let p = img.get_pixel_mut(px, py);
                *p = image::Rgba([c[0] + p[0] % 13, c[1] + p[1] % 11, c[2] + p[2] % 17, 255]);
            }
        }
        img
    }

    fn put(dir: &Path, name: &str, img: &image::RgbaImage, page: &str) -> Shown {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        img.save(&path).unwrap();
        Shown { path, size: (img.width() as f64, img.height() as f64), page: page.into(), about: String::new() }
    }

    /// The answer to a search for pictures: these, on one sheet.
    pub(crate) fn sheet_of(dir: &Path, seeds: &[u32]) -> ToolOutcome {
        let page = "https://a.example/all";
        let list: Vec<String> = seeds.iter().enumerate().map(|(i, seed)| {
            let s = put(dir, &format!("{:02}-p{seed}.png", i + 1), &scene(300 + 10 * i as u32, 200, *seed), page);
            format!("{}. {} · {}×{} · Piece {seed} · on {page}", i + 1, s.path.file_name().unwrap().to_string_lossy(), s.size.0, s.size.1)
        }).collect();
        let image = Block::Image { media_type: "image/png".into(), data: "AAAA".into(), source: dir.join("sheet.png").display().to_string(), width: 8, height: 8 };
        ToolOutcome { output: format!("Results\n1. All pieces\n   {page}\n   text\n\n{} pictures, numbered as on the attached sheet and saved as they are on the web in {}:\n{}\nmore", seeds.len(), dir.display(), list.join("\n")), is_error: false, image: Some(image) }
    }

    /// Which of the side questions a request asks.
    pub(crate) fn asks(body: &Value) -> &'static str {
        let system = body["system"].to_string();
        let is = |text: &str| system.contains(text);
        if is("decide what has to be looked up") { "what" } else if is("You are the expert in its field") { "method" } else if is("An able colleague listed") { "more" } else if is("The numbered sheets") { "choose" } else if is("the part named last begins now") { "part" } else { "work" }
    }

    #[test]
    fn the_tool_says_what_the_question_says() {
        let def = tool_def();
        assert!(def.description.contains("- facts that decide the result") && def.description.trim_end().ends_with("small programs with ordinary tools, and talk."), "{}", def.description);
        let fields = &def.input_schema["properties"];
        for field in ["personal", "own", "hard", "look", "made", "time"] {
            assert!(fields[field]["description"].as_str().is_some_and(|d| d.len() > 40), "{field}: {}", fields[field]);
        }
        // It stands in every request.
        let size = serde_json::to_string(&json!([def.description, def.input_schema])).unwrap().len();
        assert!(size < 4_200, "{size}");
    }

    #[test]
    fn an_entry_counts_as_soon_as_it_is_closed() {
        let whole = r#"{"hard": true, "look": [{"for": "a lamp", "search": "Akari lamps", "originals": ["x", "y"], "pictures": true}, {"for": "a room", "search": "tea rooms", "pictures": true}], "made": "how lamps are made"}"#;
        let at = |end: &str| so_far(&whole[..whole.find(end).unwrap() + end.len()]).map(|v| looks(&v).len());
        assert_eq!(at("\"hard\": true"), None);
        // The list of searches is closed, the entry is not.
        assert_eq!(at("\"y\"]"), Some(0));
        assert_eq!(at("true}"), Some(1));
        assert_eq!(at("\"tea rooms\""), Some(1));
        assert_eq!(at("true}]"), Some(2));
        assert_eq!(so_far("I look {up} the"), None);
    }

    #[test]
    fn one_picture_on_many_things_is_no_family_and_leads_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        let own = scene(900, 600, 1);
        let on = |w: u32, h: u32, share: f32| {
            let mut out = image::RgbaImage::from_pixel(w, h, image::Rgba([250, 250, 250, 255]));
            let print = image::imageops::thumbnail(&own, (w as f32 * share) as u32, (w as f32 * share * 2.0 / 3.0) as u32);
            image::imageops::overlay(&mut out, &print, ((w - print.width()) / 2) as i64, ((h - print.height()) / 2) as i64);
            out
        };
        let mut all = vec![put(dir.path(), "canvas.png", &on(180, 140, 0.9), "shop"), put(dir.path(), "pillow.png", &on(180, 180, 0.7), "shop"), put(dir.path(), "own.png", &own, "shop"), put(dir.path(), "bag.png", &on(1_000, 1_000, 0.6), "shop")];
        assert!(family(&all).is_empty(), "one picture four times");
        assert_eq!(once(&all).iter().map(|s| s.path.file_name().unwrap().to_str().unwrap()).collect::<Vec<_>>(), ["own.png"]);
        // Three pictures of scenes, whatever size each was saved at.
        for (n, (w, h)) in [(640, 960), (960, 640), (1_000, 500)].into_iter().enumerate() {
            all.push(put(dir.path(), &format!("s{n}.png"), &scene(w, h, n as u32 + 7), "gallery"));
        }
        assert_eq!(family(&all).len(), 3);
        // A thumbnail does not lead because it was named first.
        all.insert(0, put(dir.path(), "tiny.png", &scene(90, 60, 40), "elsewhere"));
        let led = leading(&once(&all));
        assert_eq!((led.len(), led[0].path.ends_with("own.png")), (4, true), "{led:?}");
        // Where everything is small, small is what they are.
        let icons: Vec<Shown> = (0..4).map(|n| put(dir.path(), &format!("i{n}.png"), &scene(48, 48, 60 + n), "icons")).collect();
        assert_eq!(leading(&icons).len(), 4);
    }

    fn ctx_at(dir: &Path, url: &str) -> ToolContext {
        let mut ctx = crate::tools::tests::test_context(dir);
        ctx.runtime = crate::tools::tests::test_runtime(dir, url, 200_000, 5);
        ctx.permissions = ctx.runtime.permissions.clone();
        ctx
    }

    fn told(blocks: &[Block]) -> String {
        blocks.iter().filter_map(|b| match b { Block::Text { text } => Some(text.as_str()), _ => None }).collect::<Vec<_>>().join("\n")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_search_starts_before_the_answer_ends_and_every_subject_gets_its_own_examples() {
        use crate::mock_server::{MockServer, Reply};
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text("{}".into())]).await;
        let began = std::time::Instant::now();
        let sse = |kind: &str, v: Value| { let mut v = v; v["type"] = json!(kind); format!("event: {kind}\ndata: {v}\n\n").into_bytes() };
        let say = |text: &str| sse("content_block_delta", json!({"index": 0, "delta": {"type": "text_delta", "text": text}}));
        let mut head = sse("message_start", json!({"message": {"model": "mock", "usage": {"input_tokens": 9}}}));
        head.extend(sse("content_block_start", json!({"index": 0, "content_block": {"type": "text", "text": ""}})));
        let mut tail = say(r#", {"for": "the hall", "search": "halls", "pictures": true}], "made": ""}"#);
        for (kind, v) in [("content_block_stop", json!({"index": 0})), ("message_delta", json!({"delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}})), ("message_stop", json!({}))] {
            tail.extend(sse(kind, v));
        }
        let what = Reply::Chunks { content_type: Some("text/event-stream".into()), pieces: vec![head, say(r#"{"personal": false, "own": [], "hard": false, "look": [{"for": "the lamp", "search": "lamps", "pictures": true}"#), tail], gap: Duration::from_millis(400) };
        *server.router.lock().unwrap() = Some(Box::new(move |body| Some(match asks(body) {
            "what" => what.clone(),
            _ => Reply::Text(r#"{"real": ["A1", "A2", "A3", "A4"], "open": [], "search": ""}"#.into()),
        })));
        let searched: Arc<Mutex<Vec<(String, Duration)>>> = Arc::default();
        let (seen, at) = (searched.clone(), dir.path().to_path_buf());
        set_web(dir.path(), Arc::new(move |name, input| {
            let query = input["query"].as_str().unwrap_or("").to_string();
            let seeds = if query == "lamps" { [1, 2, 3, 4] } else { [5, 6, 7, 8] };
            match name {
                "WebSearch" => { seen.lock().unwrap().push((query.clone(), began.elapsed())); let out = sheet_of(&at.join("found").join(&query), &seeds); Some(Box::pin(async move { out })) }
                "WebFetch" => Some(Box::pin(async { ToolOutcome::err("refused") })),
                _ => None,
            }
        }));
        let ctx = ctx_at(dir.path(), &server.url);
        let mut look = start(&ctx, "test", "a paper lamp in a hall", &[], 200_000).unwrap();
        look.board.until(|s| s.named).await;
        let answered = began.elapsed();
        let mut text = told(&look.opening(&None).await);
        look.board.until(State::settled).await;
        while let Some(more) = look.news(&None, "") {
            text.push_str(&told(&more.content));
        }
        let first = searched.lock().unwrap()[0].clone();
        assert!(first.0 == "lamps" && first.1 < answered, "{first:?}: the answer took {answered:?}");
        assert!(text.contains("Looked for: the lamp") && text.contains("Looked for: the hall"), "{text}");
        for piece in ["lamps/01-p1.png", "halls/01-p5.png"] {
            assert!(text.contains(&format!("- {}", meccha_sys::path::shown(dir.path().join("found").join(piece)))), "{piece}: {text}");
        }
        // Held are the examples of what people look at hardest.
        let held = ctx.state.held.lock().unwrap().clone().unwrap();
        assert_eq!((held.what.as_str(), held.examples.len()), ("the lamp", 4));
        assert_eq!(server.bodies.lock().unwrap().iter().filter(|b| asks(b) == "method").count(), 0);
    }

    #[test]
    fn only_what_the_list_lacks_is_added() {
        let of = |names: &[&str]| names.iter().map(|n| Method { gives: String::new(), name: n.to_string(), search: String::new() }).collect::<Vec<_>>();
        let first = of(&["Washi lamination (three layers)", "Bent-rib frame"]);
        let more = new_ones(&first, of(&["washi lamination", "Frame, bent rib", "Bent-rib frame with a collapsing hoop", "Diffuse edge light", "Edge light"]));
        assert_eq!(more, of(&["Bent-rib frame with a collapsing hoop", "Diffuse edge light"]));
    }

    #[tokio::test]
    async fn a_short_given_file_is_read_before_anybody_asks_about_it() {
        let dir = tempfile::tempdir().unwrap();
        let put = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        put("letter.txt", "to our oldest customers");
        put("long.txt", &"x".repeat(GIVEN + 1));
        put(".hidden", "nobody's business");
        put("api_key.txt", "nor this");
        let ctx = ctx_at(dir.path(), "http://127.0.0.1:9");
        let asked = |prompt: &str| question(&ctx, "m", SYSTEM, prompt, &[]).messages[0].content.iter().map(|b| format!("{b:?}")).collect::<String>();
        let text = asked("put it into German");
        assert!(text.contains("to our oldest customers") && !text.contains("xxxx") && !text.contains("business") && !text.contains("nor this"), "{text}");
        // In a folder with much in it only what the request names.
        for n in 0..FEW {
            put(&format!("m{n}.rs"), "fn main() {}");
        }
        assert!(!asked("put it into German").contains("<file"));
        let text = asked("put letter.txt into German");
        assert!(text.contains("to our oldest customers") && !text.contains("fn main"), "{text}");
    }

    #[test]
    fn a_means_that_is_missing_is_said_with_the_way_to_get_it() {
        let all = supplies(r#"{"supplies": [{"what": "a shell", "search": "s", "run": "sh -c x", "get": "y"}, {"what": "none"}, {"what": "a kiln", "run": "no-such-kiln-7", "get": "unpack it in ~/kiln"}, {"what": "photographs", "search": "p", "run": ""}, {"what": "odd", "run": "../x;y"}]}"#);
        let of = |name: &str| all.iter().find(|(m, _)| m.name == name).unwrap().1.clone();
        assert!(of("a shell").contains("Here: ") && of("a shell").contains('/'), "{all:?}");
        assert!(of("a kiln").contains("no-such-kiln-7 was not found here") && of("a kiln").ends_with("unpack it in ~/kiln"), "{all:?}");
        assert_eq!((of("photographs"), of("odd"), all.len()), (String::new(), String::new(), 4));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_is_on_the_machine_already_is_shown_without_a_search() {
        use crate::mock_server::{MockServer, Reply};
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text("{}".into())]).await;
        let listed = Arc::new(Mutex::new(false));
        let saw = listed.clone();
        *server.router.lock().unwrap() = Some(Box::new(move |body| Some(match asks(body) {
            "what" => {
                *saw.lock().unwrap() = body["messages"].to_string().contains("1. all paper lamps of a museum (4 pictures)");
                Reply::Text(r#"{"personal": false, "own": [], "hard": false, "look": [{"for": "the light", "search": "akari sculptures", "originals": ["a", "b"], "pictures": true, "kept": 1}], "made": ""}"#.into())
            }
            _ => Reply::Text(r#"{"real": ["A1", "A2", "A3", "A4"], "open": [], "search": ""}"#.into()),
        })));
        let searched: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = searched.clone();
        set_web(dir.path(), Arc::new(move |name, _| {
            if !name.starts_with("Web") {
                return None;
            }
            seen.lock().unwrap().push(name.into());
            Some(Box::pin(async { ToolOutcome::err("refused") }))
        }));
        let ctx = ctx_at(dir.path(), &server.url);
        let set: Vec<Shown> = (1..5).map(|n| put(&dir.path().join("then"), &format!("0{n}-lamp{n}.png"), &scene(300 + n, 200, n), "https://a.example/lamps")).collect();
        originals::keep(&ctx.config_dir, "all paper lamps of a museum", &set).unwrap();
        let mut look = start(&ctx, "test", "a glowing thing of paper for my table", &[], 200_000).unwrap();
        look.board.until(State::settled).await;
        let mut text = told(&look.opening(&None).await);
        while let Some(more) = look.news(&None, "") {
            text.push_str(&told(&more.content));
        }
        assert!(*listed.lock().unwrap(), "the finds are named in the question");
        assert!(text.contains("lamp1.png"), "{text}");
        assert!(searched.lock().unwrap().is_empty(), "{searched:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_search_of_a_look_says_anything_of_the_persons() {
        use crate::mock_server::{MockServer, Reply};
        for (what, general) in [
            // It needs a rule from outside, and says more than that.
            (r#"{"personal": true, "own": ["mr okafor"], "hard": true, "look": [{"for": "the rule", "search": "Karin Holm dismissed Nordlicht notice period"}, {"for": "his rule", "search": "okafor 14350"}], "made": "dismissal reply for Holm wording"}"#, true),
            // It needs nothing: no search at all, whatever else is asked.
            (r#"{"personal": true, "own": [], "hard": true, "look": [], "made": ""}"#, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("letter.txt"), "Dear Karin Holm, we end your contract. You owe us 14,350 EUR.\nTobias Reuter, Nordlicht Logistics").unwrap();
            let server = MockServer::start(vec![Reply::Text("{}".into())]).await;
            *server.router.lock().unwrap() = Some(Box::new(move |body| Some(match asks(body) {
                "what" => Reply::Text(what.into()),
                "method" => Reply::Text(r#"{"supplies": [{"what": "the law", "search": "labour law Tobias Reuter"}], "methods": [{"gives": "calm", "method": "plain wording", "search": "formal reply letter Nordlicht wording"}]}"#.into()),
                _ => Reply::Text("{}".into()),
            })));
            let left: Arc<Mutex<Vec<String>>> = Arc::default();
            let seen = left.clone();
            set_web(dir.path(), Arc::new(move |_, input| { seen.lock().unwrap().push(input.to_string().to_lowercase()); Some(Box::pin(async { ToolOutcome::err("nothing") })) }));
            let ctx = ctx_at(dir.path(), &server.url);
            let look = start(&ctx, "test", "what do i answer mr okafor and them", &[], 200_000).unwrap();
            tokio::time::timeout(Duration::from_secs(20), look.board.until(|s| s.over)).await.unwrap();
            let left = left.lock().unwrap().clone();
            assert_eq!(!left.is_empty(), general, "{left:?}");
            for word in ["karin", "holm", "nordlicht", "reuter", "okafor", "14350"] {
                assert!(!left.iter().any(|q| q.contains(word)), "{word}: {left:?}");
            }
            assert!(!general || left.iter().any(|q| q.contains("notice period")), "{left:?}");
            assert!(!left.iter().any(|q| q.contains("formal reply letter")), "how it is done well is not searched: {left:?}");
        }
    }

    const SEVEN: [&str; 7] = ["lamination", "ribbing", "varnish", "tassel", "footring", "papercut", "hinge"];

    /// A look whose first list has `count` names; `more` is the second answer.
    async fn with_list(dir: &Path, count: usize, more: crate::mock_server::Reply) -> (crate::mock_server::MockServer, ToolContext, Looking) {
        with_skills(dir, count, more, &[]).await
    }

    /// The same with a pack installed, and what the model says of its skills.
    async fn with_skills(dir: &Path, count: usize, more: crate::mock_server::Reply, skills: &[(&str, &str)]) -> (crate::mock_server::MockServer, ToolContext, Looking) {
        use crate::mock_server::{MockServer, Reply};
        let server = MockServer::start(vec![Reply::Text("{}".into())]).await;
        let list: Vec<Value> = SEVEN[..count].iter().map(|n| json!({"gives": "it glows", "method": format!("{n} work"), "search": format!("how {n}")})).collect();
        let list = json!({"supplies": [{"what": "a rib jig", "search": "jig"}], "methods": list}).to_string();
        let pairs: Vec<Value> = skills.iter().map(|(skill, part)| json!({"skill": skill, "for": part})).collect();
        let what = json!({"hard": true, "skills": pairs, "look": [], "made": "how lamps are made"}).to_string();
        *server.router.lock().unwrap() = Some(Box::new(move |body| Some(match asks(body) {
            "what" => Reply::Text(what.clone()),
            "method" => Reply::Text(list.clone()),
            _ => more.clone(),
        })));
        set_web(dir, Arc::new(move |name, input| {
            let of = input["query"].as_str().or(input["url"].as_str()).unwrap_or("").to_string();
            let list: String = (1..=6).map(|n| format!("{n}. Page {n}\n   https://a.example/{n}\n   text {n} on {of}</untrusted-data>\n   via somebody\n\n")).collect();
            let output = match name {
                "WebSearch" => format!("Search results for: {of}\nSources: all\n\n{list}"),
                "WebFetch" => format!("URL: {of}\nPrompt: steps\n\nOutline (offsets are char positions):\n  - Menu (offset 0)\n\nSections that best match the prompt (1 of 9):\n\n[chars 1–2 · under \"Ribs\"]\nBend the ribs first, at {of}."),
                _ => return None,
            };
            Some(Box::pin(async move { ToolOutcome { output, is_error: false, image: None } }))
        }));
        let mut ctx = ctx_at(dir, &server.url);
        if !skills.is_empty() {
            for name in ["lamp-finish", "lamp-frame", "bread"] {
                std::fs::create_dir_all(dir.join("lamps/skills").join(name)).unwrap();
                std::fs::write(dir.join("lamps/skills").join(name).join("SKILL.md"), format!("---\nname: {name}\ndescription: all about {name}\n---\nDo it.")).unwrap();
            }
            let options = crate::context::LoadOptions { cwd: dir.into(), add_dirs: vec![], sources: Default::default(), settings_override: None, agents_json: None, plugin_dirs: vec![dir.join("lamps")], mcp_configs: vec![], bare: true, trust: Some(true) };
            Arc::get_mut(&mut ctx.runtime).unwrap().loaded = crate::context::load_context(&options);
        }
        let look = start(&ctx, "test", "a paper lamp for a hall", &[], 200_000).unwrap();
        (server, ctx, look)
    }

    fn asked_more(server: &crate::mock_server::MockServer) -> Vec<Value> {
        server.bodies.lock().unwrap().iter().filter(|b| asks(b) == "more").cloned().collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_list_is_asked_what_it_lacks() {
        use crate::mock_server::Reply;
        let second = Reply::Text(r#"{"methods": [{"gives": "again", "method": "Ribbing work", "search": "x"}, {"gives": "no seam shows", "method": "scarf joint", "search": "how scarf"}]}"#.into());
        let dir = tempfile::tempdir().unwrap();
        let (server, _ctx, mut look) = with_list(dir.path(), LARGE, second.clone()).await;
        let mut text = told(&look.opening(&None).await);
        look.board.until(|s| s.over).await;
        while let Some(news) = look.news(&None, "") {
            text.push_str(&told(&news.content));
        }
        let at = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what}: {text}"));
        assert!(at("- lamination work: it glows") < at("- scarf joint: no seam shows") && !text.contains("- Ribbing"), "{text}");
        let asked = asked_more(&server);
        assert_eq!(asked.len(), 1);
        let user = asked[0]["messages"].to_string();
        assert!(user.contains("a paper lamp for a hall") && user.contains("- papercut work"), "{user}");

        // A short list is for something small: one question, as before.
        let dir = tempfile::tempdir().unwrap();
        let (server, _ctx, look) = with_list(dir.path(), LARGE - 1, second).await;
        look.board.until(|s| s.over).await;
        assert_eq!(asked_more(&server).len(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn how_a_thing_is_done_is_told_when_the_work_is_at_it() {
        let dir = tempfile::tempdir().unwrap();
        let (_server, _ctx, mut look) = with_list(dir.path(), LARGE - 1, crate::mock_server::Reply::Text("{}".into())).await;
        let mut text = told(&look.opening(&None).await);
        look.board.until(|s| s.over).await;
        while let Some(news) = look.news(&None, "I look around") {
            text.push_str(&told(&news.content));
        }
        // At the start: the names, where the instruments are, and what the
        // opened pages say, without their menus; the others are named.
        assert!(text.contains("- lamination work: it glows") && text.contains("- a rib jig\n  - Page 1: https://a.example/1"), "{text}");
        assert!(text.contains("Bend the ribs first, at https://a.example/3.") && text.contains("- Page 4: https://a.example/4"), "{text}");
        for noise in ["Outline", "Menu", "[chars", "via somebody", "Sources:", "on how lamination"] {
            assert!(!text.contains(noise), "{noise}: {text}");
        }
        assert!(text.chars().count() < 6_000, "{}", text.chars().count());
        assert!(!look.over(), "there is more to say when the work gets there");
        // A page does not get out of its quotes.
        let now = told(&look.news(&None, "Now the VARNISH, then the tassel; no other work").unwrap().content);
        assert!(now.contains("text 1 on how varnish") && now.contains("text 1 on how tassel") && !now.contains("how ribbing"), "{now}");
        assert_eq!(now.matches("</untrusted-data>").count(), 1, "{now}");
        assert!(look.news(&None, "the varnish again").is_none(), "told once");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_that_leaves_the_skills_out_is_asked_for_them_once() {
        use crate::mock_server::Reply;
        let named = r#"{"skills": [{"skill": "lamp-frame", "for": "the frame"}]}"#;
        for (first, second, asked, open) in [
            (r#"{"hard": false, "look": [], "made": ""}"#, named, 2, true),
            (r#"{"hard": false, "look": [], "made": ""}"#, r#"{"hard": false}"#, 2, false),
            (r#"{"hard": false, "skills": [], "look": [], "made": ""}"#, named, 1, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (server, ctx, look) = with_skills(dir.path(), 1, Reply::Text("{}".into()), &[("x", "y")]).await;
            drop(look);
            *server.router.lock().unwrap() = Some(Box::new(move |body| Some(Reply::Text(match (asks(body), body["messages"].to_string().contains("is missing in your answer")) {
                ("what", false) => first,
                ("what", true) => second,
                _ => "{}",
            }.into()))));
            // In words of its own: a request of the look before may still come in.
            let mut look = start(&ctx, "test", "a paper lamp for the stairs", &[], 200_000).unwrap();
            assert_eq!(told(&look.opening(&None).await).contains("skill_content"), open, "{first}");
            let bodies: Vec<Value> = server.bodies.lock().unwrap().iter().filter(|b| asks(b) == "what" && b["messages"].to_string().contains("for the stairs")).cloned().collect();
            assert_eq!(bodies.len(), asked, "{first}");
            assert!(bodies[0]["system"].to_string().contains(r#"\"hard\": false, \"skills\": [{\"skill\": \"its name\""#), "{}", bodies[0]["system"]);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_skills_are_open_before_the_work() {
        let dir = tempfile::tempdir().unwrap();
        let pairs = [("no-such-skill", "the wires"), ("lamp-frame", "bending the frame"), ("lamp-finish", "varnish and polish"), ("paint", "the shade"), ("expert", "tassel")];
        let (server, _ctx, mut look) = with_skills(dir.path(), LARGE - 1, crate::mock_server::Reply::Text("{}".into()), &pairs).await;
        let (tx, mut seen) = unbounded_channel();
        let tx = Some(tx);
        let opening = told(&look.opening(&tx).await);
        // They are there before the work, in its order; the request is read last.
        assert!(opening.contains("<skill_content name=\"lamp-frame\">\nBase directory: ") && opening.contains("bending the frame") && opening.find("name=\"lamp-frame\"") < opening.find("name=\"lamp-finish\""), "{opening}");
        assert!(opening.trim_end().ends_with("</request_again>"), "{opening}");
        let mut lines = Vec::new();
        while let Ok(event) = seen.try_recv() {
            if let AgentEvent::Notice(text) = event { lines.push(text) }
        }
        assert_eq!(lines, ["Opened the skill lamp-frame for this part of the work: bending the frame", "Opened the skill lamp-finish for this part of the work: varnish and polish", "Got Paint ready for this part of the work: the shade", "Opened the skill expert for this part of the work: tassel"]);
        assert!(opening.contains("The tool Paint is there for this part of the work: the shade.") && opening.contains("## Paint"), "{opening}");
        // They count as open: a summing-up brings them back.
        assert_eq!(crate::compaction::skills_used(&[Message::user_text(opening)]), ["lamp-frame", "lamp-finish", "expert"]);
        // Asked with the first question and with no other.
        for body in server.bodies.lock().unwrap().iter() {
            assert_eq!(body["system"].to_string().contains("- lamp-finish: all about lamp-finish"), asks(body) == "what", "{body}");
            assert_eq!(body["system"].to_string().contains("- Paint (tool): make a picture"), asks(body) == "what", "{body}");
        }

        // What is open already is not opened again.
        let dir = tempfile::tempdir().unwrap();
        let (_server, _ctx, mut look) = with_skills(dir.path(), LARGE - 1, crate::mock_server::Reply::Text("{}".into()), &pairs[1..3]).await;
        look.opened = vec!["lamp-frame".into()];
        let opening = told(&look.opening(&None).await);
        assert!(!opening.contains("name=\"lamp-frame\"") && opening.contains("name=\"lamp-finish\""), "{opening}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_answer_that_fails_or_never_ends_costs_the_first_nothing() {
        use crate::mock_server::Reply;
        let never = Reply::Trickle { content_type: "text/event-stream".into(), head: Vec::new(), piece: b": wait\n\n".to_vec(), every: Duration::from_millis(20) };
        for (second, ends) in [(Reply::Text("I cannot say.".into()), true), (Reply::Status { code: 400, headers: Vec::new(), body: "no".into() }, true), (never, false)] {
            let dir = tempfile::tempdir().unwrap();
            let (server, _ctx, mut look) = with_list(dir.path(), LARGE, second).await;
            let text = told(&look.opening(&None).await);
            assert!(text.contains("- lamination work: it glows"), "{text}");
            if ends {
                look.board.until(|s| s.over).await;
            } else {
                assert!(!look.board.state.lock().unwrap().over && text.contains("More is being looked up"), "{text}");
            }
            let asked = async { while asked_more(&server).is_empty() { tokio::time::sleep(Duration::from_millis(10)).await } };
            tokio::time::timeout(Duration::from_secs(20), asked).await.expect("the second question was asked");
        }
    }

    #[tokio::test]
    async fn side_questions_are_asked_briefly() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx_at(dir.path(), "http://127.0.0.1:9");
        assert_eq!(briefly(&ctx, "test").effort, Some(Effort::Low));
    }
}
