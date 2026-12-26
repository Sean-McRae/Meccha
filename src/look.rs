//! What the agent sees when it looks at its own work.
//!
//! Whoever makes something well keeps going back to the same spot, looks at
//! it before and after a change, and holds it next to the real thing. Here
//! that is what looking gives by itself: a picture of its own work comes
//! back with what is different since the last look at the same thing, and,
//! where real examples are held (`judge::Held`), with one small picture of
//! real ones, the last look and this one beside each other. The same thing
//! seen again is known by how it was reached: the same file, the same page
//! after the same steps, the same command. All of it is measured; what it
//! means is for whoever looks. What changed comes instead of the
//! whole: before and now side by side, close up, for the price of one picture.

use crate::provider::Block;
use crate::tools::{ToolContext, ToolOutcome};
use serde_json::Value;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// Looks kept to compare the next one with.
const VIEWS: usize = 24;
const VIEW_BYTES: usize = 32 << 20;
/// Less than this share of a picture changed is said in words only.
const WORTH_SEEING: f64 = 0.03;
/// Another state of a page shares less of the picture than this.
const SAME_VIEW: f64 = 0.35;
/// The real ones shown with a thing not seen before stay in sight this long.
const APART: usize = 3;

/// The looks of a session and its helpers.
pub struct Looks {
    began: SystemTime,
    kept: Mutex<Kept>,
}

impl Default for Looks {
    fn default() -> Self {
        Looks { began: SystemTime::now(), kept: Mutex::default() }
    }
}

#[derive(Default)]
struct Kept {
    /// The newest last.
    views: Vec<View>,
    /// By agent: each has its own page and its own work.
    eyes: HashMap<String, Eyes>,
    told_of_card: bool,
    sounds: Vec<Sound>,
}

/// One sound as it was heard the last time.
struct Sound {
    who: String,
    file: PathBuf,
    part: String,
    trace: meccha_watch::Trace,
    worked: usize,
    written: SystemTime,
}

/// One thing as it looked the last time.
struct View {
    who: String,
    at: Spot,
    picture: Vec<u8>,
    /// Of the picture as it was taken.
    size: (u32, u32),
    /// Of `Eyes::worked` and `Eyes::loads`.
    worked: usize,
    loads: usize,
    /// When a file was written, and by which command.
    written: Option<SystemTime>,
    run: Option<(String, SystemTime)>,
    /// What changed in it since it was last shown beside the real ones.
    drift: f64,
    moment: Moment,
}

/// Which moment of a page a picture shows; its file name says so.
#[derive(Clone, Debug, PartialEq)]
enum Moment {
    /// It stands still.
    Any,
    At(String),
    /// It moves by itself, and nobody knows.
    Unknown,
}

fn moment_of(file: &Path) -> Moment {
    let name = file.file_stem().and_then(|n| n.to_str()).unwrap_or("");
    match name.strip_prefix("screenshot-").and_then(|n| n.split_once('-')) {
        Some((_, "moving")) => Moment::Unknown,
        Some((_, at)) if at.starts_with("at") => Moment::At(at.to_string()),
        _ => Moment::Any,
    }
}

/// Said once, of a page that draws by itself: whoever measures it here
/// measures the processor.
const NO_CARD: &str = "Pages are drawn by the processor here, without a graphics card: frame rates measured here do not tell how fast this runs on a machine with one.";

const UNCERTAIN: &str = "This scene moves by itself, so how much of it changed since the last look is not certain. The same moment, before and after, is what `shot` shows with `at` (seconds after opening).";

/// Where a look went.
#[derive(Clone, Debug, Default, PartialEq)]
struct Spot {
    /// The file, or the page without its port.
    place: String,
    /// The part of it.
    part: String,
    /// The steps taken on the page.
    steps: u64,
}

/// What one agent did so far, as far as it bears on what it sees.
#[derive(Default)]
struct Eyes {
    /// Calls that may have changed the work.
    worked: usize,
    /// The commands among them, and when each was done.
    runs: Vec<(String, SystemTime)>,
    local: bool,
    page: String,
    steps: Vec<String>,
    /// Its address as it was opened, the same steps as calls, and the sets of
    /// views kept to be taken again.
    url: String,
    did: Vec<Value>,
    sets: Vec<Value>,
    loads: usize,
    looks: usize,
    /// `worked` and `looks` when the real ones were last shown.
    shown: Option<(usize, usize)>,
    /// Where the pictures of rows go.
    folder: Option<PathBuf>,
}

/// The agent has a page of this computer open in the Browser.
pub(crate) fn has_page_open(ctx: &ToolContext) -> bool {
    ctx.state.looks.kept.lock().unwrap().eyes.get(&ctx.session_id).is_some_and(|e| e.local)
}

/// Calls that make or change things.
pub(crate) fn works(name: &str) -> bool {
    matches!(name, "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "SymbolEdit" | "Bash" | "Script" | "Repl" | "Terminal" | "Agent" | "AgentWait" | "Paint" | "Generate") || name.starts_with("mcp__")
}

/// A page's address without the port, which changes with every server
/// started, and whether it is on this computer.
fn page_of(url: &str) -> (String, bool) {
    if url.starts_with("file:") {
        return (url.to_string(), true);
    }
    // As a person types it: `localhost:3000`.
    let full = if url.contains("://") { url.to_string() } else { format!("http://{url}") };
    let Ok(mut page) = url::Url::parse(&full) else { return (url.to_string(), false) };
    let local = page.host_str().is_some_and(|h| h == "localhost" || h.ends_with(".localhost") || h == "[::1]" || h == "0.0.0.0" || h.starts_with("127."));
    if local {
        let _ = page.set_port(None);
    }
    (page.to_string(), local)
}

impl Eyes {
    /// Follow a browser call; where its pictures were taken, each with its
    /// step.
    fn browse(&mut self, input: &Value) -> Vec<(String, Spot)> {
        let Ok(call) = crate::tools::browser::parse_call(input) else { return Vec::new() };
        let text = |key: &str| call.params.get(key).and_then(Value::as_str).unwrap_or("");
        match call.action.as_str() {
            "batch" => {
                let steps = call.params.get("steps").and_then(Value::as_array);
                let mut seen = Vec::new();
                for (i, step) in steps.into_iter().flatten().enumerate() {
                    seen.extend(self.browse(step).into_iter().map(|(_, spot)| (step.pointer("/params/view").and_then(Value::as_str).map_or_else(|| format!("Step {}", i + 1), |v| v.replacen('v', "V", 1)), spot)));
                }
                // A film is many pictures, each of another moment.
                seen.retain(|_| !call.params.get("film").is_some_and(|f| f != false));
                return seen;
            }
            "act" => {
                let inner = crate::tools::browser::inner(&call).filter(|c| c.action != "act").and_then(|_| {
                    let mut step = call.params.get("params").cloned().unwrap_or_else(|| serde_json::json!({}));
                    step.as_object_mut()?.insert("action".into(), call.params.get("action")?.clone());
                    Some(step)
                });
                return inner.map(|step| self.browse(&step)).unwrap_or_default();
            }
            "shot" | "screenshot" => {
                let part: Vec<String> = call.params.iter().filter(|(k, _)| !matches!(k.as_str(), "file_name" | "quality" | "fresh" | "view")).map(|(k, v)| format!("{k}={v}")).collect();
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                self.steps.hash(&mut hasher);
                return vec![(String::new(), Spot { place: self.page.clone(), part: part.join(" "), steps: hasher.finish() })];
            }
            "fetch" => {}
            "search" => (self.page, self.local) = (String::new(), false),
            "js" | "evaluate" if text("code").contains("location.reload") => {
                self.steps.clear();
                self.did.clear();
                self.loads += 1;
            }
            _ if !text("url").is_empty() => {
                (self.page, self.local) = page_of(text("url"));
                self.url = text("url").to_string();
                self.steps.clear();
                self.did.clear();
                self.loads += 1;
            }
            "scroll" | "mouse_wheel" | "mouse_move" | "switch" | "find_text" => self.step(&call),
            _ if crate::tools::browser::looks_only(&call) => {}
            _ => self.step(&call),
        }
        Vec::new()
    }

    fn step(&mut self, call: &crate::tools::browser::Call) {
        self.steps.push(format!("{}{:?}", call.action, call.params));
        self.did.push(serde_json::json!({"action": call.action, "params": call.params}));
    }

    /// Several views taken in one call are kept as a file, to be taken again
    /// after a change; how is said once.
    fn again(&mut self, ctx: &ToolContext, input: &Value, before: &[Value], size: Option<(u32, u32)>) -> Option<String> {
        let (key, set) = crate::pilot::views::to_keep(input, &self.url, before, size)?;
        if self.sets.contains(&set) {
            return None;
        }
        if self.folder.is_none() {
            self.folder = crate::tools::pictures::folder(ctx, "looks").ok();
        }
        let to = self.folder.as_ref()?.join(format!("views-{}.json", self.sets.len() + 1));
        std::fs::write(&to, serde_json::to_string_pretty(&set).ok()?).ok()?;
        self.sets.push(set);
        let action = if key == "views" { "shot" } else { "batch" };
        Some(format!("The same views again after a change, from loading the page on, each with what is different: {action} {{{key}: \"{}\"}}", to.display()))
    }

    /// A picture put together here, as a file.
    fn keep(&mut self, ctx: &ToolContext, picture: &[u8], kind: &str) -> Option<PathBuf> {
        if self.folder.is_none() {
            self.folder = crate::tools::pictures::folder(ctx, "looks").ok();
        }
        let to = self.folder.as_ref()?.join(format!("{:03}.{}", self.looks, if kind == "image/png" { "png" } else { "jpg" }));
        std::fs::write(&to, picture).ok()?;
        Some(to)
    }

    /// The command that was running when a file was written.
    fn made_by(&self, written: SystemTime) -> Option<(String, SystemTime)> {
        self.runs.iter().find(|(_, done)| *done >= written).filter(|(command, _)| !command.is_empty()).cloned()
    }
}

/// A picture as the model gets it, else as the file has it.
fn bytes_of(data: &str, file: &Path) -> Option<Vec<u8>> {
    crate::tools::picture::decoded(data).filter(|b| !b.is_empty()).or_else(|| std::fs::read(file).ok())
}

fn no_digits(path: &str) -> String {
    path.chars().filter(|c| !c.is_ascii_digit()).collect()
}

fn percent(share: f64) -> String {
    if share < 0.01 { "less than 1%".into() } else { format!("{:.0}%", share * 100.0) }
}

/// What to say about a look at something seen before.
fn since(change: &meccha_compare::Change, web: bool, same_file: bool, loaded: bool, size: (u32, u32)) -> String {
    if let Some((w, h)) = change.was {
        return format!("At the last look this picture was {w}×{h}; now it is {}×{}.", size.0, size.1);
    }
    if change.share == 0.0 {
        return match (web, same_file, loaded) {
            (false, true, _) => "This file was not written again since the last look at it.",
            (true, _, false) => "Nothing you can see here changed since the last look, and the page was not loaded again in between.",
            _ => "Nothing you can see here changed since the last look: what was done in between does not show in this view.",
        }.to_string();
    }
    let [x, y, w, h] = change.area;
    let tones = if change.tones { " The lines in it are where they were: only colour and light differ." } else { "" };
    format!("Since the last look at this, {} of the picture changed, within x {x} to {}, y {y} to {}.{tones}", percent(change.share), x + w - 1, y + h - 1)
}

/// What a look adds to its result.
#[derive(Default)]
struct Seen {
    said: Vec<String>,
    /// To be shown with the picture, and in its place.
    row: Option<Block>,
    instead: Option<Block>,
}

/// Follow a finished call. For each picture of the agent's own work, what is
/// to be said about it goes to the result, and what to see beside it, if
/// anything, comes back.
pub async fn after(ctx: &ToolContext, name: &str, input: &Value, outcome: &mut ToolOutcome) -> Option<Block> {
    if outcome.is_error && name != "Bash" {
        return None;
    }
    let mut before = Vec::new();
    let spots = {
        let mut kept = ctx.state.looks.kept.lock().unwrap();
        if works(name) {
            if name != "Bash" || !crate::agent::only_reads(name, input, &ctx.cwd) {
                let eyes = kept.eyes.entry(ctx.session_id.clone()).or_default();
                eyes.worked += 1;
                eyes.runs.push((input["command"].as_str().filter(|_| name == "Bash").unwrap_or("").to_string(), SystemTime::now()));
                if eyes.runs.len() > 100 {
                    eyes.runs.remove(0);
                }
            }
            return None;
        }
        match name {
            "Browser" => {
                let eyes = kept.eyes.entry(ctx.session_id.clone()).or_default();
                before.clone_from(&eyes.did);
                let spots = eyes.browse(input);
                if eyes.local { spots } else { Vec::new() }
            }
            "Read" => vec![(String::new(), Spot { part: ["region", "zoom", "pages", "cells", "part", "from"].iter().filter(|k| !input[**k].is_null()).map(|k| format!("{k}={}", input[*k])).collect(), ..Spot::default() })],
            _ => Vec::new(),
        }
    };
    let mut pictures = std::mem::take(&mut outcome.further);
    pictures.extend(outcome.image.take());
    let mut row = None;
    let several = spots.len() > 1;
    let plain = spots.first().is_some_and(|(_, spot)| spot.part.is_empty());
    // One that could not be shown leaves open which is which.
    if spots.len() == pictures.len() {
        for ((of, spot), picture) in spots.into_iter().zip(&mut pictures) {
            let Some(seen) = one(ctx, name, input, &outcome.output, spot, picture).await else { continue };
            if !seen.said.is_empty() {
                let of = if of.is_empty() { of } else { format!("{of}: ") };
                outcome.output.push_str(&format!("\n\n{of}{}", seen.said.join("\n")));
            }
            if let Some(instead) = seen.instead {
                *picture = instead;
            }
            row = row.or(seen.row);
        }
    }
    if name == "Browser" && several {
        let size = pictures.first().and_then(|p| match p {
            Block::Image { source, .. } => crate::tools::fs_tools::image_info(&std::fs::read(source).ok()?).map(|(_, w, h)| (w, h)),
            _ => None,
        });
        let mut kept = ctx.state.looks.kept.lock().unwrap();
        let said = kept.eyes.entry(ctx.session_id.clone()).or_default().again(ctx, input, &before, size.filter(|_| plain));
        if let Some(said) = said {
            outcome.output.push_str(&format!("\n\n{said}"));
        }
    }
    outcome.image = pictures.pop();
    outcome.further = pictures;
    row
}

/// One picture of a result.
async fn one(ctx: &ToolContext, name: &str, input: &Value, output: &str, spot: Spot, picture: &Block) -> Option<Seen> {
    let Block::Image { data, source, width, height, .. } = picture else { return None };
    let file = if name == "Read" { input["file_path"].as_str().unwrap_or(source) } else { source };
    let file = crate::config::resolve_user_path(file, &ctx.cwd);
    let solid = name == "Read" && crate::tools::solid::reads(&file);
    let (ctx, data, sheet, size, web) = (ctx.clone(), data.clone(), PathBuf::from(source), (*width, *height), name == "Browser");
    // One taken between timed steps, or under a name of its own, says it in words.
    let moving = web && output.contains(meccha_browser::capture::shot::MOVING);
    let web = web.then(|| if moving { Moment::Unknown } else { moment_of(&file) });
    tokio::task::spawn_blocking(move || look(&ctx, spot, &file, bytes_of(&data, if solid { &sheet } else { &file })?, size, web, solid)).await.ok().flatten()
}

/// A sound of the agent's own was heard: what is different since the last time.
pub fn heard(ctx: &ToolContext, file: &Path, part: String, trace: meccha_watch::Trace) -> Option<String> {
    let looks = &ctx.state.looks;
    let written = std::fs::metadata(file).and_then(|m| m.modified()).ok()?;
    let found = written + std::time::Duration::from_millis(50) < looks.began;
    let mut kept = looks.kept.lock().unwrap();
    let worked = kept.eyes.entry(ctx.session_id.clone()).or_default().worked;
    let sounds = &mut kept.sounds;
    let before = sounds.iter().position(|s| s.who == ctx.session_id && s.file == file && s.part == part).map(|i| sounds.remove(i));
    let said = before.filter(|b| b.worked < worked && !found).and_then(|b| match b.written == written {
        true => Some("This file was not written again since the last time it was heard.".to_string()),
        false => meccha_watch::changed(&b.trace, &trace),
    });
    sounds.push(Sound { who: ctx.session_id.clone(), file: file.to_path_buf(), part, trace, worked, written });
    while sounds.len() > VIEWS || (sounds.len() > 1 && sounds.iter().map(|s| s.trace.size()).sum::<usize>() > VIEW_BYTES) {
        sounds.remove(0);
    }
    said
}

/// One look at the agent's own work: what to say, and what to show with it.
fn look(ctx: &ToolContext, mut at: Spot, file: &Path, now: Vec<u8>, size: (u32, u32), web: Option<Moment>, solid: bool) -> Option<Seen> {
    let (web, moment) = (web.is_some(), web.unwrap_or(Moment::Any));
    let written = std::fs::metadata(file).and_then(|m| m.modified()).ok();
    let looks = &ctx.state.looks;
    if !web {
        // Found on the web, or put together by Meccha: not made here.
        let found = crate::permissions::scratch_dir().unwrap_or(&ctx.session_dir).join("pictures");
        // The file system's clock runs some milliseconds behind.
        if file.starts_with(found) {
            return None;
        }
        at.place = meccha_sys::path::shown(&file);
        // It was there before the session: how it looked is news only once
        // the agent has changed it.
        if written? + std::time::Duration::from_millis(50) < looks.began {
            let mut kept = looks.kept.lock().unwrap();
            let Eyes { worked, loads, .. } = *kept.eyes.entry(ctx.session_id.clone()).or_default();
            kept.views.retain(|v| v.who != ctx.session_id || v.at != at);
            kept.views.push(View { who: ctx.session_id.clone(), at, picture: now, size, worked, loads, written, run: None, drift: 0.0, moment });
            trim(&mut kept.views);
            return None;
        }
    }
    let mut said = Vec::new();
    let mut examples = Vec::new();
    if let Some(held) = ctx.state.held.lock().unwrap().as_mut().filter(|h| web || h.is_newer(written)) {
        // The sheet of a 3D file, many views at once, is nothing to hold
        // against a picture of a real one.
        if !solid && !held.examples.contains(&file.to_path_buf()) {
            said.extend(held.looked(at.part.is_empty().then_some(&now[..])));
            examples = if at.part.is_empty() { held.examples.clone() } else { Vec::new() };
        }
    }
    let mut kept = looks.kept.lock().unwrap();
    let Kept { views, eyes, told_of_card, .. } = &mut *kept;
    if moment != Moment::Any && !*told_of_card && !meccha_browser::launch::drawn_by_card() {
        *told_of_card = true;
        said.push(NO_CARD.to_string());
    }
    let eyes = eyes.entry(ctx.session_id.clone()).or_default();
    eyes.looks += 1;
    let run = written.filter(|_| !web).and_then(|w| eyes.made_by(w));
    // A page at the size of a phone is another view of it than a wide one.
    let taken = if web { std::fs::read(file).ok().and_then(|b| crate::tools::fs_tools::image_info(&b)).map_or(size, |(_, w, h)| (w, h)) } else { size };
    // The whole of it grows with the work.
    let alike = |v: &View| at.part.contains("full=") && v.size.0 == taken.0 || !at.part.is_empty() && !at.part.contains("full=") || v.size == taken;
    let mine = |v: &View| v.who == ctx.session_id && v.at.part == at.part && (!web || alike(v));
    // The same thing: reached the same way, or by the same command again.
    let again = |v: &View| mine(v) && (v.at == at || (run.is_some() && no_digits(&v.at.place) == no_digits(&at.place) && v.run.as_ref().zip(run.as_ref()).is_some_and(|(a, b)| a.0 == b.0 && a.1 != b.1)));
    let mut before = views.iter().rposition(again);
    let mut change = None;
    match before {
        Some(i) if views[i].worked < eyes.worked => change = meccha_compare::change(&views[i].picture, &now),
        // The same page after other steps may still show the same part. At one
        // held moment, what was changed on the running page is told too.
        None if web => {
            let near = views.iter().enumerate().rev().filter(|(_, v)| mine(v) && v.at.place == at.place && v.moment == moment && (matches!(moment, Moment::At(_)) || (v.worked < eyes.worked && moment == Moment::Any))).take(3);
            let nearest = near.filter_map(|(i, v)| Some((i, meccha_compare::change(&v.picture, &now)?))).min_by(|a, b| a.1.share.total_cmp(&b.1.share));
            if let Some((i, c)) = nearest.filter(|(_, c)| c.was.is_none() && c.share <= SAME_VIEW) {
                (before, change) = (Some(i), Some(c));
            }
        }
        _ => {}
    }
    let old = before.map(|i| views.remove(i));
    let mut drift = old.as_ref().map_or(0.0, |v| v.drift);
    let same = old.as_ref().is_some_and(|v| v.moment == moment && moment != Moment::Unknown);
    if let (Some(old), Some(change)) = (&old, &change) {
        said.push(if same || change.share == 0.0 || change.was.is_some() {
            // A held moment is always of the page as it is now.
            let loaded = old.loads != eyes.loads || moment != Moment::Any;
            since(change, web, old.at.place == at.place && old.written == written, loaded, size)
        } else {
            UNCERTAIN.to_string()
        });
        drift += change.share;
    }
    let show = !examples.is_empty() && match (&old, &change) {
        (Some(_), Some(change)) => change.share > 0.0 && drift >= WORTH_SEEING,
        (Some(_), None) => false,
        (None, _) => eyes.shown.is_none_or(|(worked, looks)| eyes.worked > worked && eyes.looks >= looks + APART),
    };
    let mut row = None;
    if show && ctx.runtime.provider.images_allowed() {
        row = beside(ctx, eyes, &examples, old.as_ref().map(|v| &v.picture), &now);
        if let Some((_, text)) = &row {
            said.push(text.clone());
            eyes.shown = Some((eyes.worked, eyes.looks));
            drift = 0.0;
        }
    }
    let mut instead = None;
    // Both of a page of a document would be too small to read.
    let close = !at.part.is_empty() && (web || at.part.contains("region=") || at.part.contains("zoom="));
    if let (true, true, None, Some(old), Some(change)) = (!solid, same, &row, &old, change.filter(|c| c.share > 0.0 && c.was.is_none())) {
        if ctx.runtime.provider.images_allowed() {
            instead = closer(ctx, eyes, &old.picture, &now, change.area, close).map(|(block, text)| {
                said.push(text);
                block
            });
        }
    }
    let (worked, loads) = (eyes.worked, eyes.loads);
    views.push(View { who: ctx.session_id.clone(), at, picture: now, size: taken, worked, loads, written, run, drift, moment });
    trim(views);
    Some(Seen { said, row: row.map(|(block, _)| block), instead })
}

fn trim(views: &mut Vec<View>) {
    while views.len() > VIEWS || (views.len() > 1 && views.iter().map(|v| v.picture.len()).sum::<usize>() > VIEW_BYTES) {
        views.remove(0);
    }
}

/// What changed, before and now, for no more than the picture itself costs.
fn closer(ctx: &ToolContext, eyes: &mut Eyes, before: &[u8], now: &[u8], area: [u32; 4], whole: bool) -> Option<(Block, String)> {
    let part = meccha_compare::part(before, now, area, now.len(), whole)?;
    let to = eyes.keep(ctx, &part.data, part.media_type)?;
    let [x, y, w, h] = part.area;
    let much = if part.enlarged > 1 { format!(", {} times enlarged", part.enlarged) } else { String::new() };
    let sides = if part.stacked { "above" } else { "left" };
    let text = format!("Attached instead of the whole: x {x} to {}, y {y} to {} of it{much}, {sides} at the last look, {} now.", x + w - 1, y + h - 1, if part.stacked { "below" } else { "right" });
    Some((crate::tools::picture::block(&part.data, part.media_type, to.display().to_string(), part.size.0, part.size.1), text))
}

/// Two real ones, the last look and this one, in one small picture.
fn beside(ctx: &ToolContext, eyes: &mut Eyes, examples: &[PathBuf], before: Option<&Vec<u8>>, now: &[u8]) -> Option<(Block, String)> {
    let mut files: Vec<Vec<u8>> = examples.iter().filter_map(|p| std::fs::read(p).ok()).filter(|b| b != now).take(2).collect();
    let real = files.len();
    if real == 0 {
        return None;
    }
    files.extend(before.cloned());
    files.push(now.to_vec());
    let (picture, kind, width, height) = meccha_compare::glimpse(&files)?;
    let to = eyes.keep(ctx, &picture, kind)?;
    let real = if real == 1 { "a real one" } else { "two real ones" };
    let last = if before.is_some() { ", this at the last look, and now" } else { ", then this" };
    let text = format!("Attached first, small and side by side: {real}{last}. After it the picture itself.");
    Some((crate::tools::picture::block(&picture, kind, meccha_sys::path::shown(&to), width, height), text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A room: a box on a ground, with lines to follow.
    fn room(ink: u8, x0: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_fn(480, 320, |x, y| {
            let boxed = (x0..x0 + 160).contains(&x) && (80..240).contains(&y);
            image::Rgb(if boxed && x / 8 % 2 == 0 { [ink, 60, 70] } else { [200, (y / 2) as u8, 180] })
        })
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
        out.into_inner()
    }

    struct Desk {
        dir: tempfile::TempDir,
        ctx: ToolContext,
    }

    impl Desk {
        fn new(held: bool) -> Desk {
            let dir = tempfile::tempdir().unwrap();
            let ctx = crate::tools::tests::test_context(dir.path());
            let desk = Desk { dir, ctx };
            if held {
                let real = ["a.png", "b.png", "c.png"].map(|n| desk.put(n, &room(90, 150))).into();
                *desk.ctx.state.held.lock().unwrap() = Some(crate::judge::Held::new("rooms", real));
                // File times are coarser than the clock.
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            desk
        }

        fn put(&self, name: &str, picture: &[u8]) -> PathBuf {
            let at = self.dir.path().join(name);
            std::fs::write(&at, picture).unwrap();
            at
        }

        /// A call whose result shows this picture, if any: what was added to
        /// the result, and the row.
        async fn call(&self, name: &str, input: Value, picture: Option<(&Path, &[u8])>) -> (String, Option<Block>) {
            let image = picture.map(|(at, bytes)| crate::tools::picture::block(bytes, "image/png", at.display().to_string(), 480, 320));
            let mut outcome = ToolOutcome { output: String::new(), is_error: false, image, further: Vec::new() };
            let row = after(&self.ctx, name, &input, &mut outcome).await;
            (outcome.output.trim().to_string(), row)
        }

        async fn work(&self) {
            self.call("Edit", json!({"file_path": "x"}), None).await;
        }

        async fn read(&self, name: &str) -> (String, Option<Block>) {
            let at = self.dir.path().join(name);
            self.call("Read", json!({"file_path": name}), Some((&at, &std::fs::read(&at).unwrap()))).await
        }

        async fn shot(&self, picture: &[u8]) -> (String, Option<Block>) {
            let at = self.put("shot.png", picture);
            self.call("Browser", json!({"action": "shot"}), Some((&at, picture))).await
        }

        async fn go(&self, input: Value) {
            self.call("Browser", input, None).await;
        }
    }

    #[tokio::test]
    async fn a_look_at_ones_own_work_stands_beside_the_real_ones_and_the_look_before() {
        let desk = Desk::new(true);
        desk.put("out.png", &room(90, 100));
        let (said, row) = desk.read("out.png").await;
        assert!(said.contains("two real ones, then this") && !said.contains("last look"), "{said}");
        let Some(Block::Image { width, height, data, source, .. }) = row else { panic!("a row") };
        assert!(crate::tools::picture::tokens(width, height) <= 540 && data.len() < 100_000 && Path::new(&source).is_file(), "{width}x{height} {}", data.len());
        // The same again, with nothing done in between: nothing to add.
        assert!(matches!(desk.read("out.png").await, (said, None) if said.is_empty()));
        // Work that was not rendered, and work that does not show.
        desk.work().await;
        assert!(matches!(desk.read("out.png").await, (said, None) if said == "This file was not written again since the last look at it."));
        desk.work().await;
        std::thread::sleep(std::time::Duration::from_millis(20));
        desk.put("out.png", &room(90, 100));
        let (said, row) = desk.read("out.png").await;
        assert!(said.starts_with("Nothing you can see here changed since the last look: what was done") && row.is_none(), "{said}");
        // Another colour, then another place: before and after.
        desk.work().await;
        desk.put("out.png", &room(20, 100));
        let (said, row) = desk.read("out.png").await;
        assert!(said.contains("% of the picture changed, within x 9") && said.contains("only colour and light differ") && said.contains("this at the last look, and now") && row.is_some(), "{said}");
        desk.work().await;
        desk.put("out.png", &room(20, 220));
        let (said, row) = desk.read("out.png").await;
        assert!(said.contains("of the picture changed") && !said.contains("only colour") && row.is_some(), "{said}");
        // A part looked at closely is no whole to hold beside the real ones.
        desk.work().await;
        let at = desk.dir.path().join("out.png");
        let (said, row) = desk.call("Read", json!({"file_path": "out.png", "region": {"x": 0, "y": 0, "width": 9, "height": 9}}), Some((&at, &room(0, 0)))).await;
        assert!(said.is_empty() && row.is_none(), "{said}");
        // The real ones themselves are not its work.
        assert!(matches!(desk.read("a.png").await, (said, None) if said.is_empty()));
    }

    #[tokio::test]
    async fn a_file_the_person_brought_is_compared_once_it_is_changed() {
        let desk = Desk::new(false);
        let at = desk.put("theirs.png", &room(90, 100));
        std::fs::File::options().write(true).open(&at).unwrap().set_modified(SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
        // Looked at as often as it likes, it says nothing.
        assert!(matches!(desk.read("theirs.png").await, (said, None) if said.is_empty()));
        desk.work().await;
        assert!(matches!(desk.read("theirs.png").await, (said, None) if said.is_empty()));
        desk.work().await;
        desk.put("theirs.png", &room(20, 100));
        let (said, _) = desk.read("theirs.png").await;
        assert!(said.contains("% of the picture changed, within x 9") && said.contains("only colour and light differ"), "{said}");
    }

    // A batch looks at one page in two sizes; after a change each is held
    // against the one of its own size.
    #[tokio::test]
    async fn each_picture_of_a_batch_is_compared_with_its_own_last_look() {
        let desk = Desk::new(false);
        let small = |ink: u8| {
            let mut out = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_fn(200, 400, |x, y| image::Rgb(if (40..120).contains(&x) && x / 8 % 2 == 0 { [ink, 60, 70] } else { [200, (y / 2) as u8, 180] })).write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let views = json!({"action": "batch", "steps": [{"action": "navigate", "url": "http://localhost:8000/"}, {"action": "shot"}, {"action": "viewport_size", "width": 200, "height": 400}, {"action": "shot"}]});
        let mut said = Vec::new();
        for (n, ink) in [(0, 90), (1, 20)] {
            let files = [desk.put(&format!("wide{n}.png"), &room(90, 100)), desk.put(&format!("phone{n}.png"), &small(ink))];
            let mut blocks: Vec<Block> = files.iter().map(|f| crate::tools::browser::image_block(f).unwrap()).collect();
            let mut outcome = ToolOutcome { output: String::new(), is_error: false, image: blocks.pop(), further: blocks };
            after(&desk.ctx, "Browser", &views, &mut outcome).await;
            assert!(outcome.image.is_some() && outcome.further.len() == 1);
            let (told, file) = outcome.output.split_once("The same views again").map_or((outcome.output.as_str(), None), |(told, how)| (told.trim_end(), Some(how)));
            assert_eq!(file.is_some(), n == 0, "said once");
            said.push(told.to_string());
            desk.work().await;
        }
        assert_eq!(said[0], "");
        assert!(said[1].contains("Step 2: Nothing you can see here changed") && said[1].contains("Step 4: Since the last look at this, ") && !said[1].contains("this picture was"), "{}", said[1]);
    }

    #[tokio::test]
    async fn the_same_view_of_a_page_is_known_by_the_way_there() {
        let desk = Desk::new(false);
        let open = |port: u32| json!({"action": "batch", "params": {"steps": [{"action": "navigate", "params": {"url": format!("http://localhost:{port}/index.html")}}, {"action": "wait", "seconds": 1}]}});
        let turn = json!({"action": "js", "code": "view(30)"});
        desk.go(json!({"action": "navigate", "url": "https://example.com/rooms"})).await;
        desk.shot(&room(90, 100)).await;
        desk.work().await;
        assert_eq!(desk.shot(&room(90, 100)).await.0, "", "a page of the web is not the agent's work");
        desk.go(open(8000)).await;
        desk.go(turn.clone()).await;
        assert_eq!(desk.shot(&room(90, 100)).await.0, "");
        desk.work().await;
        let (said, row) = desk.shot(&room(90, 100)).await;
        assert!(said.ends_with("the page was not loaded again in between.") && row.is_none(), "{said}");
        // Another server, the same page and steps: a change that is seen.
        desk.work().await;
        desk.go(open(8001)).await;
        desk.go(turn).await;
        let (said, row) = desk.shot(&room(20, 100)).await;
        assert!(said.starts_with("Since the last look at this, ") && row.is_none(), "no real ones, no row: {said}");
        // Another place on it is another view, and moving on is no change.
        desk.go(json!({"action": "scroll", "down": true})).await;
        let far = room(255, 300).iter().rev().copied().collect::<Vec<u8>>();
        assert_eq!(desk.shot(&far).await.0, "", "not even a picture");
        // Steps that show the same all the same are the same view.
        desk.work().await;
        desk.go(open(8001)).await;
        desk.go(json!({"action": "js", "code": "view(30); document.title"})).await;
        let (said, _) = desk.shot(&room(20, 108)).await;
        assert!(said.contains("of the picture changed"), "{said}");
    }

    /// A look at a page: what was said, and the picture that came with it.
    impl Desk {
        async fn seen(&self, file: &str, input: Value, picture: &[u8]) -> (String, u32, u32, usize) {
            let at = self.put(file, picture);
            let image = crate::tools::picture::block(picture, "image/png", at.display().to_string(), 480, 320);
            let mut outcome = ToolOutcome { output: String::new(), is_error: false, image: Some(image), further: Vec::new() };
            after(&self.ctx, "Browser", &input, &mut outcome).await;
            let Some(Block::Image { width, height, data, .. }) = outcome.image else { panic!("a picture") };
            (outcome.output.trim().to_string(), width, height, data.len())
        }
    }

    #[tokio::test]
    async fn what_changed_on_a_page_comes_close_up_before_and_now_for_the_price_of_one() {
        let desk = Desk::new(false);
        desk.go(json!({"action": "navigate", "url": "http://localhost:8000/"})).await;
        let shot = json!({"action": "shot"});
        let room = |lamp: u8| {
            let mut img = image::load_from_memory(&room(90, 100)).unwrap().into_rgb8();
            image::imageops::replace(&mut img, &image::RgbImage::from_pixel(20, 20, image::Rgb([lamp, 30, 30])), 400, 40);
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let (said, _, _, one) = desk.seen("screenshot-1-at2100.png", shot.clone(), &room(200)).await;
        // Who draws is said once, and only where it is the processor.
        assert_eq!(said, if meccha_browser::launch::drawn_by_card() { "" } else { NO_CARD });
        // Nothing changed: the answer is that.
        desk.work().await;
        let (said, w, h, _) = desk.seen("screenshot-2-at2100.png", shot.clone(), &room(200)).await;
        assert!(said.starts_with("Nothing you can see here changed since the last look: what was done") && (w, h) == (480, 320), "{said}");
        // The lamp and nothing else.
        desk.work().await;
        let (said, w, h, both) = desk.seen("screenshot-3-at2100.png", shot.clone(), &room(90)).await;
        assert!(said.contains("less than 1% of the picture changed, within x 39") && said.contains("times enlarged, left at the last look, right now."), "{said}");
        assert!(w * h <= 480 * 320 && both <= one, "{w}x{h} {both} of {one}");
        // Changed on the running page, at the same moment.
        desk.go(json!({"action": "evaluate", "code": "lamp.color.set('red')"})).await;
        let (said, w, _, _) = desk.seen("screenshot-31-at2100.png", shot.clone(), &room(200)).await;
        assert!(said.contains("times enlarged, left at the last look") && w != 480, "{said}");
        desk.go(json!({"action": "navigate", "url": "http://localhost:8000/"})).await;
        // Another moment, or none that is known, is not measured.
        for file in ["screenshot-4-at3000.png", "screenshot-5-moving.png", "screenshot-6-moving.png"] {
            desk.work().await;
            let (said, w, _, _) = desk.seen(file, shot.clone(), &room(if file.contains('5') { 200 } else { 90 })).await;
            assert!(if file.contains('4') { said.is_empty() } else { said == UNCERTAIN } && w == 480, "{file}: {said}");
        }
        assert!(matches!((moment_of(Path::new("/x/screenshot-6-moving.jpg")), moment_of(Path::new("screenshot-6.jpg"))), (Moment::Unknown, Moment::Any)));
    }

    #[tokio::test]
    async fn what_changed_in_a_file_comes_close_up_too() {
        let desk = Desk::new(false);
        let lamp = |lamp: u8| {
            let mut img = image::load_from_memory(&room(90, 100)).unwrap().into_rgb8();
            image::imageops::replace(&mut img, &image::RgbImage::from_pixel(20, 20, image::Rgb([lamp, 30, 30])), 400, 40);
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        for (input, ink) in [(json!({"file_path": "out.png"}), 200), (json!({"file_path": "doc.pdf", "pages": "2"}), 200)] {
            let name = input["file_path"].as_str().unwrap().to_string();
            let look = async |picture: &[u8]| {
                std::thread::sleep(std::time::Duration::from_millis(20));
                let at = desk.put(&name, picture);
                let image = crate::tools::picture::block(picture, "image/png", at.display().to_string(), 480, 320);
                let mut outcome = ToolOutcome { output: String::new(), is_error: false, image: Some(image), further: Vec::new() };
                after(&desk.ctx, "Read", &input, &mut outcome).await;
                let Some(Block::Image { width, .. }) = outcome.image else { panic!("a picture") };
                (outcome.output.trim().to_string(), width)
            };
            desk.work().await;
            assert_eq!(look(&lamp(ink)).await.1, 480);
            desk.work().await;
            let (said, width) = look(&lamp(90)).await;
            assert!(said.contains("less than 1% of the picture changed") && said.contains("times enlarged, left at the last look, right now.") && width != 480, "{name}: {said}");
            // Much of it changed: the picture itself.
            desk.work().await;
            let (said, width) = look(&room(0, 30)).await;
            assert!(said.contains("of the picture changed") && width == 480, "{name}: {said}");
        }
    }

    #[tokio::test]
    async fn many_quick_looks_bring_one_row_and_a_command_run_again_is_the_same_view() {
        let desk = Desk::new(true);
        desk.go(json!({"action": "navigate", "url": "http://127.0.0.1:1/"})).await;
        let mut rows = 0;
        for i in 0..40u32 {
            desk.go(json!({"action": "key_press", "key": "w"})).await;
            rows += usize::from(desk.shot(&room(90, i * 7)).await.1.is_some());
        }
        assert_eq!(rows, 1);
        let desk = Desk::new(true);
        for (name, x) in [("room-1201.png", 100), ("room-1202.png", 180)] {
            desk.work().await;
            std::thread::sleep(std::time::Duration::from_millis(20));
            desk.put(name, &room(90, x));
            desk.call("Bash", json!({"command": "python3 render.py"}), None).await;
            let (said, row) = desk.read(name).await;
            assert!(row.is_some() && said.contains("this at the last look") == (x == 180), "{said}");
        }
    }

    #[tokio::test]
    async fn what_reads_otherwise_than_the_real_ones_is_measured() {
        let desk = Desk::new(true);
        let mut dark = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(480, 320, image::Rgb([2, 2, 2])).write_to(&mut dark, image::ImageFormat::Png).unwrap();
        desk.put("dark.png", dark.get_ref());
        let (said, _) = desk.read("dark.png").await;
        assert!(said.contains("100% of it is almost black, of the real ones 0 to ") && said.contains("one even tone"), "{said}");
        assert!(!desk.read("dark.png").await.0.contains("almost black"), "said once");
    }
}
