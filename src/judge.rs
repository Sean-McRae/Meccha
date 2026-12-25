//! A blind judge before a piece of work is handed over.
//!
//! The maker is a poor judge of a match: it knows what it meant. So when a
//! turn made something and real examples of that kind are at hand, somebody
//! who has seen neither the work nor the talk about it gets a row of real
//! ones with the result among them, unlabelled, and says which does not
//! belong and why. A result that is picked out goes back with the reasons,
//! biggest first; one that is not stands beside the real ones, which is the
//! only finish line that counts. It says what was seen and decides nothing
//! else: no rule about what the work should be lives here.

use crate::provider::{Block, ChatRequest, Message};
use crate::tools::ToolContext;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The work goes on for as long as it gets better: only this many versions
/// in a row that are no closer to the real ones than the best end it.
const STALE: usize = 3;
const TIME: Duration = Duration::from_secs(60);
pub const OPEN: &str = "<blind_judge>";

/// The real ones this work is held against, and what was made since.
#[derive(Clone, Debug)]
pub struct Held {
    pub what: String,
    pub examples: Vec<PathBuf>,
    pub since: SystemTime,
    /// Whether the examples are of one hand (pieces of one source) or only
    /// of one kind (six good ones by six makers).
    pub alike: bool,
    /// The result as the agent last named it (Paint's file, Compare's result).
    pub made: Option<PathBuf>,
    /// The newest picture the agent took of its own work, running or
    /// rendered: a page's opening says little about what comes after it.
    pub view: Option<PathBuf>,
    /// Whether the browser is on a page of this computer.
    local: bool,
    /// How the real ones read at a glance.
    glances: Option<Vec<[f64; 3]>>,
}

/// The page a browser call opens, wherever in the call it stands.
fn opens(input: &Value) -> Option<bool> {
    match input {
        Value::Object(map) => map.iter().filter_map(|(k, v)| match v.as_str() {
            Some(url) if k == "url" => Some(url.starts_with("file:") || url::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h == "localhost" || h == "[::1]" || h == "0.0.0.0" || h.starts_with("127."))).unwrap_or(false)),
            _ => opens(v),
        }).last(),
        Value::Array(list) => list.iter().filter_map(opens).last(),
        _ => None,
    }
}

/// The agent looked at a picture of its own work: remember it as what there
/// is to judge, and say how it reads beside the real ones where that is
/// plainly different. Measured, no opinion.
pub fn own_look(held: &std::sync::Mutex<Option<Held>>, tool: &str, input: &Value, image: Option<&Block>) -> Option<String> {
    let mut guard = held.lock().unwrap();
    let held = guard.as_mut()?;
    if tool == "Browser" {
        held.local = opens(input).unwrap_or(held.local);
    }
    let Some(Block::Image { source, .. }) = image else { return None };
    let file = PathBuf::from(source);
    let mine = match tool {
        "Browser" => held.local,
        "Read" => std::fs::metadata(&file).and_then(|m| m.modified()).is_ok_and(|t| t >= held.since) && !held.examples.contains(&file),
        _ => false,
    };
    if !mine || !file.is_file() {
        return None;
    }
    let examples = &held.examples;
    let real = held.glances.get_or_insert_with(|| examples.iter().take(8).filter_map(|p| meccha_compare::glance(p)).collect());
    let said = meccha_compare::at_a_glance(&std::fs::read(&file).ok()?, real);
    held.view = Some(file);
    (!said.is_empty()).then(|| format!("Measured beside the real ones ({}): {}. Meant so by what this view shows, or a fault?", held.what, said.join("; ")))
}

impl Held {
    pub fn new(what: &str, examples: Vec<PathBuf>, alike: bool) -> Held {
        Held { what: what.to_string(), examples, alike, since: SystemTime::now(), made: None, view: None, local: false, glances: None }
    }

    /// A new request in the same conversation: the examples stay for the piece
    /// they were found for, and say nothing about other work. Returns that
    /// piece as it is now, which nobody has to judge again.
    pub fn next_request(held: &mut Option<Held>) -> Option<u64> {
        let print = held.as_ref().and_then(|h| print_of(h.made.as_ref()?));
        if print.is_none() {
            *held = None;
        }
        print
    }

    /// What the agent worked on as its result, else how it last saw it.
    fn named(&self) -> Option<PathBuf> {
        self.made.clone().or_else(|| self.view.clone())
    }

    /// The agent worked on this file as its result.
    pub fn note(&mut self, file: &Path) {
        if !self.examples.iter().any(|e| e == file) {
            self.made = Some(file.to_path_buf());
        }
    }

    /// What was made: what the agent named, else the newest page, else the
    /// newest picture under the working folder that was not there before.
    fn result(&self, cwd: &Path) -> Option<PathBuf> {
        if let Some(made) = self.named().filter(|m| m.is_file()) {
            return Some(made);
        }
        let mut new: Vec<(bool, SystemTime, PathBuf)> = Vec::new();
        for entry in ignore::WalkBuilder::new(cwd).max_depth(Some(4)).build().flatten().take(5_000) {
            let path = entry.path();
            let picture = path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "gif" | "jpg" | "jpeg" | "webp" | "bmp"));
            let when = entry.metadata().ok().and_then(|m| m.modified().ok());
            let page = is_page(path);
            if let Some(when) = when.filter(|w| (picture || page) && *w >= self.since) {
                new.push((page, when, path.to_path_buf()));
            }
        }
        new.into_iter().max().map(|(_, _, p)| p)
    }
}

fn is_page(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "html" | "htm" | "svg"))
}

/// A picture of a page, gone when it was used.
struct Shot(PathBuf);

impl Drop for Shot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What a person sees of a file: a picture is itself, a page is opened and
/// photographed. The place of the picture, kept as long as it is needed.
async fn seen(ctx: &ToolContext, file: &Path) -> Option<(PathBuf, Option<Shot>)> {
    if !is_page(file) {
        return Some((file.to_path_buf(), None));
    }
    let url = url::Url::from_file_path(file).ok()?.to_string();
    let browser = |input: Value| async move { crate::tools::registry::guarded_call(ctx, "Browser", &input).await };
    if browser(json!({"action": "navigate", "params": {"url": url}})).await.is_error {
        return None;
    }
    // Scenes load and move: give it the time a person would.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let shot = browser(json!({"action": "screenshot", "params": {}})).await;
    let Some(Block::Image { data, .. }) = shot.image else { return None };
    let to = std::env::temp_dir().join(format!("meccha-seen-{}.png", uuid::Uuid::new_v4().simple()));
    let shot = Shot(to.clone());
    std::fs::write(&to, base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).ok()?).ok()?;
    Some((to, Some(shot)))
}

/// What the judge said about one version.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub file: PathBuf,
    /// The version judged.
    pub print: u64,
    pub picked: bool,
    pub sure: u64,
    pub why: Vec<String>,
    /// How it compares with the best version before it.
    pub against_best: Step,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    First,
    Closer,
    /// The judge did not hold to one answer.
    Even,
    Worse,
}

/// The rounds of one turn: how many there were, and the best so far.
#[derive(Default)]
pub struct Rounds {
    pub count: usize,
    /// Versions copied, judged or not.
    taken: usize,
    stale: usize,
    /// Every version there was: a copy, and what a person sees of it.
    versions: Vec<(PathBuf, PathBuf)>,
    /// How many of them the maker has seen side by side.
    offered: usize,
    last: Option<u64>,
    /// A copy of the best version, and what a person sees of it.
    best: Option<(PathBuf, PathBuf)>,
    /// The file the best version was made in.
    of: Option<PathBuf>,
}

impl Rounds {
    /// Rounds of a turn that begins with this version already there.
    pub fn after(print: Option<u64>) -> Rounds {
        Rounds { last: print, ..Rounds::default() }
    }

    /// Whether another version is worth waiting for.
    pub fn open(&self) -> bool {
        self.stale < STALE
    }

    fn settle(&mut self, step: Step, copy: Option<(PathBuf, PathBuf)>) {
        self.count += 1;
        match step {
            Step::First | Step::Closer => {
                self.stale = 0;
                self.best = copy.or(self.best.take());
            }
            Step::Even | Step::Worse => self.stale += 1,
        }
    }
}

const ALIKE: &str = "You judge a row of pictures. All but one come from the same source; one was made by somebody else to belong among them. Decide which one it is, from what you see: how it is built, its shapes and proportions, how light and shade are drawn, its detail, its edges, its colors. What a piece shows (another person, other clothes, another object) says nothing: the real ones differ in that too.";
const OF_A_KIND: &str = "You judge several pictures of one kind of thing. All but one show finished, respected work by different makers; one is somebody's attempt to stand among them. Decide which one it is, from what you see: how well it is built and composed, its shapes, materials and light, its detail and finish, its type and spacing where there are any. That they differ in style, subject or how they were photographed says nothing.";
const CLOSER: &str = "The first pictures in this row are real. The last two are attempts to make one more that belongs among them: the last but one is X, the last is Y. Decide which attempt comes closer to belonging, from how it is built, its shapes and proportions, light and shade, detail, edges and finish; not from what it shows.\nAnswer with JSON only: {\"closer\": \"X\" or \"Y\"}";
const ANSWER: &str = "\nThen say what gives it away, biggest first, each as something its maker could change: which part, what is there now, what the real ones have there instead, and what cures it: the method by the name people who make such things use for it, one that can be carried out. Be concrete about shapes, tones and positions.\nAnswer with JSON only: {\"odd\": 3, \"sure\": 0 to 100, \"why\": [{\"part\": \"…\", \"now\": \"…\", \"real\": \"…\", \"cure\": \"…\"}]}";

fn read(reply: &str) -> Option<(usize, u64, Vec<String>)> {
    let after = reply.rsplit_once("</think>").map_or(reply, |(_, r)| r);
    let (s, e) = after.find('{').zip(after.rfind('}')).filter(|(s, e)| s < e)?;
    let v: Value = serde_json::from_str(&after[s..=e]).ok()?;
    let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.trim_matches(|c: char| !c.is_ascii_digit()).parse().ok());
    let why = v["why"].as_array().into_iter().flatten().filter_map(|w| {
        let of = |k: &str| w[k].as_str().unwrap_or("").trim().to_string();
        match w.as_str() {
            Some(text) => Some(text.trim().to_string()),
            None => (!of("part").is_empty()).then(|| {
                let cure = of("cure");
                let cure = if cure.is_empty() || cure == "…" { String::new() } else { format!(". What cures it: {cure}") };
                format!("{}: {}. The real ones: {}{cure}", of("part"), of("now").trim_end_matches('.'), of("real").trim_end_matches('.'))
            }),
        }
    }).filter(|w| !w.is_empty()).take(6).collect();
    Some((number(&v["odd"])? as usize, number(&v["sure"]).unwrap_or(50).min(100), why))
}

/// Whether `new` comes closer to the real ones than `best`: asked in both
/// orders, because the place in a row sways a judge too.
async fn step(ctx: &ToolContext, model: &str, examples: &[PathBuf], best: &Path, new: &Path) -> Step {
    let bytes = |p: &Path| std::fs::read(p).ok();
    let (Some(old), Some(new)) = (bytes(best), bytes(new)) else { return Step::Even };
    let real: Vec<Vec<u8>> = examples.iter().take(4).filter_map(|p| bytes(p)).collect();
    let mut wins = 0;
    for new_last in [true, false] {
        let mut row = real.clone();
        row.extend(if new_last { [old.clone(), new.clone()] } else { [new.clone(), old.clone()] });
        let picture = tokio::task::spawn_blocking(move || meccha_compare::row(&row)).await.ok().flatten();
        let Some(picture) = picture.and_then(|p| crate::tools::paint::attach(p, "the row".into())) else { return Step::Even };
        let request = ChatRequest::new(model, CLOSER, vec![Message::user_blocks(vec![picture])], Vec::new(), 6_000);
        let Ok(Ok(reply)) = tokio::time::timeout(TIME, ctx.runtime.provider.complete(&request)).await else { return Step::Even };
        let text = reply.text();
        let after = text.rsplit_once("</think>").map_or(text.as_str(), |(_, r)| r);
        let said = after.split_once("closer").and_then(|(_, r)| r.chars().find(|c| matches!(c, 'X' | 'Y')));
        wins += match said {
            Some(c) => if (c == 'Y') == new_last { 1 } else { -1 },
            None => 0,
        };
    }
    match wins {
        2 => Step::Closer,
        -2 => Step::Worse,
        _ => Step::Even,
    }
}

/// What one of several attempts made.
pub struct Made {
    /// The file a person would look at.
    pub file: Option<PathBuf>,
    /// The result in words: the file's text, or the report and the changes.
    pub text: String,
}

/// Files judged by how they look.
pub fn is_seen(path: &Path) -> bool {
    is_page(path) || path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "gif" | "jpg" | "jpeg" | "webp" | "bmp"))
}

const BETTER_SEEN: &str = "Two people did the same task. The last picture but one in this row is the result of X, the last one the result of Y; pictures before them, if there are any, are real examples to measure them by. Decide which result serves the person who asked better: does it show what was asked for, does it hold together, is it as well made as the best work of its kind. Look closely before you decide.\nAnswer with JSON only: {\"why\": \"the biggest difference\", \"better\": \"X\" or \"Y\"}";
const BETTER_READ: &str = "Two people did the same task, X and Y. Decide which result serves the person who asked better: is it right, is it complete, does it do what was asked and nothing that was not, is it well made. Length is no merit, nor is how sure somebody sounds; what is said to have been checked counts only where it shows.\nAnswer with JSON only: {\"why\": \"the biggest difference\", \"better\": \"X\" or \"Y\"}";

/// The choice in a judge's reply.
fn choice(reply: &str, key: &str) -> Option<char> {
    let after = reply.rsplit_once("</think>").map_or(reply, |(_, r)| r);
    after.rsplit_once(&format!("\"{key}\"")).and_then(|(_, r)| r.chars().find(|c| matches!(c, 'X' | 'Y')))
}

/// Whether `new` is better than `old` for this task, asked in both orders:
/// `None` when the judge does not hold to one answer.
pub async fn better(ctx: &ToolContext, task: &str, old: &Made, new: &Made) -> Option<bool> {
    let model = ctx.runtime.model.clone();
    let mut looks = None;
    if let (Some(a), Some(b)) = (old.file.as_ref().filter(|f| is_seen(f)), new.file.as_ref().filter(|f| is_seen(f))) {
        let bytes = |p: PathBuf| std::fs::read(p).ok();
        let (a, _shot_a) = seen(ctx, a).await?;
        let (b, _shot_b) = seen(ctx, b).await?;
        let real: Vec<Vec<u8>> = ctx.state.held.lock().unwrap().as_ref().map(|h| h.examples.clone()).unwrap_or_default().into_iter().take(4).filter_map(bytes).collect();
        looks = Some((real, bytes(a)?, bytes(b)?));
    }
    let clip = |t: &str| t.chars().take(16_000).collect::<String>();
    let mut wins = 0;
    for new_last in [true, false] {
        let mut content = vec![Block::Text { text: format!("The task:\n{}", clip(task)) }];
        let system = match &looks {
            Some((real, a, b)) => {
                let mut row = real.clone();
                row.extend(if new_last { [a.clone(), b.clone()] } else { [b.clone(), a.clone()] });
                let picture = tokio::task::spawn_blocking(move || meccha_compare::row(&row)).await.ok().flatten()?;
                content.push(crate::tools::paint::attach(picture, "the row".into())?);
                BETTER_SEEN
            }
            None => {
                let (x, y) = if new_last { (old, new) } else { (new, old) };
                content.push(Block::Text { text: format!("<result_of_X>\n{}\n</result_of_X>\n\n<result_of_Y>\n{}\n</result_of_Y>", clip(&x.text), clip(&y.text)) });
                BETTER_READ
            }
        };
        let request = ChatRequest::new(&model, system, vec![Message::user_blocks(content)], Vec::new(), 8_000);
        let Ok(Ok(reply)) = tokio::time::timeout(TIME * 2, ctx.runtime.provider.complete(&request)).await else { return None };
        wins += match choice(&reply.text(), "better")? {
            'Y' if new_last => 1,
            'X' if !new_last => 1,
            _ => -1,
        };
    }
    match wins {
        2 => Some(true),
        -2 => Some(false),
        _ => None,
    }
}

/// A copy of a version and of what is seen of it, so nothing good is lost.
fn keep(ctx: &ToolContext, file: &Path, seen: &Path, count: usize) -> Option<(PathBuf, PathBuf)> {
    let dir = crate::tools::pictures::folder(ctx, "versions").ok()?;
    let name = file.file_name()?.to_string_lossy();
    let (copy, look) = (dir.join(format!("{:02}-{name}", count + 1)), dir.join(format!("{:02}-seen.png", count + 1)));
    std::fs::copy(file, &copy).ok()?;
    std::fs::copy(seen, &look).ok()?;
    Some((copy, look))
}

/// A judgement that runs while the maker works on.
pub type Judging = tokio::task::JoinHandle<(Rounds, Option<(Verdict, Option<Message>)>)>;

/// Judge the version there is now, beside the work: the first look from
/// outside comes with the first version, not after an hour of polishing.
pub fn beside(ctx: ToolContext, model: String, mut rounds: Rounds) -> Judging {
    tokio::spawn(async move {
        let said = match judge(&ctx, &model, &mut rounds, true).await {
            Some(verdict) => {
                let message = feedback(&ctx, &verdict, &rounds, true).await;
                Some((verdict, Some(message)))
            }
            None => None,
        };
        (rounds, said)
    })
}

/// Whether the maker named a result that has not been judged yet.
pub fn waiting(ctx: &ToolContext, rounds: &Rounds) -> bool {
    let made = ctx.state.held.lock().unwrap().as_ref().filter(|h| h.examples.len() >= 3).and_then(|h| h.named());
    made.and_then(|m| print_of(&m)).is_some_and(|p| rounds.last != Some(p))
}

fn print_of(file: &Path) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::fs::read(file).ok()?.hash(&mut hasher);
    Some(hasher.finish())
}

/// Show a judge the current result among the real ones. `None` when there is
/// nothing to judge, or this version was judged before. `early`: the maker is
/// still at work, so only what it named itself is looked at.
pub async fn judge(ctx: &ToolContext, model: &str, rounds: &mut Rounds, early: bool) -> Option<Verdict> {
    let held = ctx.state.held.lock().unwrap().clone().filter(|h| h.examples.len() >= 3)?;
    let cwd = ctx.cwd.clone();
    let (examples, alike, before) = (held.examples.clone(), held.alike, rounds.last);
    let (file, print) = tokio::task::spawn_blocking(move || {
        let file = if early { held.named()? } else { held.result(&cwd)? };
        let print = print_of(&file).filter(|p| before != Some(*p))?;
        Some((file, print))
    }).await.ok()??;
    let (picture, _kept) = seen(ctx, &file).await?;
    // The maker may go on changing the file: what is judged, and what is
    // kept, is this version and no later one.
    let (copy, picture) = keep(ctx, &file, &picture, rounds.taken)?;
    rounds.taken += 1;
    if print_of(&copy) != Some(print) {
        return None; // it changed meanwhile; the new one gets its own turn
    }
    let version = (copy, picture.clone());
    rounds.versions.push(version.clone());
    // One of the real ones again would pass, and is no work of its own.
    let (mine, theirs) = (picture.clone(), examples.clone());
    let taken = tokio::task::spawn_blocking(move || meccha_compare::taken_from(&std::fs::read(mine).ok()?, &theirs)).await.ok().flatten();
    if let Some((from, share)) = taken {
        rounds.last = Some(print);
        // On the way it is only where the work starts from.
        return (!early).then(|| Verdict {
            file,
            print,
            picked: true,
            sure: 100,
            why: vec![format!("It is still {}: {:.0}% of its shading follows that one step for step. Give its parts new outlines, and take their finish from other pieces.", from.file_name().unwrap_or_default().to_string_lossy(), share * 100.0)],
            against_best: Step::First,
        });
    }
    let (real, shown) = (examples.clone(), picture.clone());
    let rows = tokio::task::spawn_blocking(move || {
        let seed = SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |t| t.as_nanos() as u64);
        (0..2u64).filter_map(|n| meccha_compare::blind_row(&examples, &picture, seed.wrapping_add(n)).ok()).collect::<Vec<_>>()
    }).await.ok()?;
    let system = format!("{}{ANSWER}", if alike { ALIKE } else { OF_A_KIND });
    let mut verdict = Verdict { file, print, picked: false, sure: 0, why: Vec::new(), against_best: Step::First };
    let mut asked = 0;
    // One right guess among a few pictures is often luck, and work sent back
    // for luck gets worse: only what is picked out in both rows counts.
    let mut hits = 0;
    for (row, place) in rows {
        let picture = crate::tools::paint::attach(row.picture?, "the row".into())?;
        let request = ChatRequest::new(model, &system, vec![Message::user_blocks(vec![Block::Text { text: row.text }, picture])], Vec::new(), 6_000);
        let Ok(Ok(reply)) = tokio::time::timeout(TIME, ctx.runtime.provider.complete(&request)).await else { continue };
        let Some((odd, sure, why)) = read(&reply.text()) else { continue };
        asked += 1;
        if odd == place {
            hits += 1;
            verdict = Verdict { picked: hits == 2, sure, why, ..verdict };
        }
    }
    if asked == 0 {
        return None;
    }
    rounds.last = Some(print);
    if let Some((_, best)) = &rounds.best {
        // Passing is as close as it gets.
        verdict.against_best = if verdict.picked { step(ctx, model, &real, best, &shown).await } else { Step::Closer };
    }
    let better = matches!(verdict.against_best, Step::First | Step::Closer);
    // Another file that is no closer, made on the way, is a trial and not
    // the result: nothing to say about it.
    if early && !better && rounds.of.as_ref().is_some_and(|of| *of != verdict.file) {
        return None;
    }
    if better {
        rounds.of = Some(verdict.file.clone());
    }
    rounds.settle(verdict.against_best, Some(version));
    Some(verdict)
}

/// The judge's words as the next piece of work, with the row to see it by.
/// Before work that had several versions is handed over: all of them beside
/// real ones, once, because the last is often not the best.
pub async fn versions(ctx: &ToolContext, rounds: &mut Rounds) -> Option<Message> {
    if rounds.versions.len() < 2 || rounds.offered == rounds.versions.len() {
        return None;
    }
    rounds.offered = rounds.versions.len();
    let real: Vec<PathBuf> = ctx.state.held.lock().unwrap().as_ref().map(|h| h.examples.iter().take(3).cloned().collect()).unwrap_or_default();
    // The latest ones, and the first: seldom are there more.
    let mut shown: Vec<&(PathBuf, PathBuf)> = rounds.versions.iter().rev().take(5).collect();
    if rounds.versions.len() > 5 {
        shown.push(&rounds.versions[0]);
    }
    shown.reverse();
    let files: Vec<Vec<u8>> = real.iter().chain(shown.iter().map(|v| &v.1)).filter_map(|p| std::fs::read(p).ok()).collect();
    let picture = tokio::task::spawn_blocking(move || meccha_compare::row(&files)).await.ok().flatten().and_then(|p| crate::tools::paint::attach(p, "real ones, then every version".into()))?;
    let list = shown.iter().enumerate().map(|(i, (copy, _))| format!("{}. {}", i + 1, copy.display())).collect::<Vec<_>>().join("\n");
    Some(Message::user_blocks(vec![Block::Text { text: format!("{OPEN}\nBefore this is handed over: attached are {} real ones, then every version you made, oldest first:\n{list}\nThe last is not always the best. Look at them as somebody who sees them for the first time: which belongs best among the real ones, whole and well made? If it is not the last, copy it to where the result belongs, and what is made from it with it. Then finish; no new round is needed for this.\n</blind_judge>", real.len()) }, picture]))
}

/// What the maker is told. `early`: while it is still at work.
pub async fn feedback(ctx: &ToolContext, verdict: &Verdict, rounds: &Rounds, early: bool) -> Message {
    let examples = ctx.state.held.lock().unwrap().as_ref().map(|h| h.examples.clone()).unwrap_or_default();
    let name = crate::tools::fs_tools::rel_display(&ctx.cwd, &verdict.file);
    let when = if early { "While you work" } else { "Before this is handed over" };
    // Only where they looked. What such a judge says is there, or in the
    // real ones, was false about half the time when it was checked against
    // the files, and makers who believed it spoiled good work.
    let places: Vec<&str> = verdict.why.iter().filter_map(|w| w.split_once(": ")).map(|(part, _)| part).collect();
    let places = if places.is_empty() { String::new() } else { format!(" They pointed at: {}.", places.join("; ")) };
    let since = match (verdict.against_best, &rounds.best) {
        (Step::Closer, _) => " This version is closer than the one before: go on this way.".to_string(),
        (Step::Worse, Some((copy, _))) => format!(" This version is further away than an earlier one, kept as {}: open the two side by side, and go on from whichever is better.", copy.display()),
        (Step::Even, Some((copy, _))) => format!(" This version is no closer than the best before it ({}): small changes no longer help. Change how the weakest part is made, or begin again from somewhere else: BestOf (ToolSearch loads it) makes several from different starts and keeps the best.", copy.display()),
        _ => String::new(),
    };
    let view = ctx.state.held.lock().unwrap().as_ref().is_some_and(|h| h.made.is_none());
    let place = if view { String::new() } else { format!(" Keep the result in {name}.") };
    let mut content = vec![Block::Text { text: format!(
        "{OPEN}\n{when}, somebody who had seen neither it nor this conversation was shown {name} among the real examples, unlabelled. They picked it out twice.{places} That says where to look, not what is wrong.\n\nAttached: real ones, yours at the right end. Look yourself, part by part: the same part of two real ones and of yours, enlarged, next to each other. Say what differs, also what nobody pointed at: gaps, lost or doubled pieces, a part that reads as something else. Change what the pictures show to be wrong and leave alone what is right; then look at the whole again. If the way you make it cannot reach that finish, change the way.{place}{since}\n</blind_judge>"
    ) }];
    let mut files: Vec<Vec<u8>> = examples.iter().take(4).filter_map(|p| std::fs::read(p).ok()).collect();
    let now = seen(ctx, &verdict.file).await;
    files.extend(now.and_then(|(p, _kept)| std::fs::read(p).ok()));
    content.extend(meccha_compare::row(&files).and_then(|p| crate::tools::paint::attach(p, "real ones, then yours".into())));
    Message::user_blocks(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_verdict_is_read_from_any_wrapping() {
        let (odd, sure, why) = read("<think>{no}</think>```json\n{\"odd\": \"#3\", \"sure\": 90, \"why\": [{\"part\": \"handle\", \"now\": \"a flat bar.\", \"real\": \"rounded, lit from the left\"}, \"no wear\", {\"part\": \"\"}]}\n```").unwrap();
        assert_eq!((odd, sure), (3, 90));
        assert_eq!(why, ["handle: a flat bar. The real ones: rounded, lit from the left", "no wear"]);
        assert!(read("I cannot tell").is_none());
    }

    #[test]
    fn a_choice_is_read_behind_reasons() {
        assert_eq!(choice("<think>\"better\": \"Y\"</think>{\"why\": \"Y is flat\", \"better\": \"X\"}", "better"), Some('X'));
        assert_eq!(choice("Both are fine", "better"), None);
    }

    #[test]
    fn the_work_goes_on_while_it_gets_better() {
        let copy = |n: &str| Some((PathBuf::from(n), PathBuf::from(n)));
        let mut r = Rounds::default();
        r.settle(Step::First, copy("a"));
        for i in 0..20 {
            r.settle(Step::Even, copy("x"));
            r.settle(Step::Worse, copy("x"));
            assert!(r.open());
            r.settle(Step::Closer, copy(&format!("b{i}")));
        }
        assert_eq!((r.count, r.best.clone().unwrap().0), (61, PathBuf::from("b19")), "only a better one replaces the best");
        (0..STALE).for_each(|_| r.settle(Step::Even, copy("x")));
        assert!(!r.open());
    }

    #[test]
    fn a_look_at_ones_own_running_work_is_what_is_judged_and_is_measured_beside_the_real_ones() {
        let dir = tempfile::tempdir().unwrap();
        let picture = |name: &str, tone: fn(u32, u32) -> [u8; 3]| {
            let at = dir.path().join(name);
            image::RgbImage::from_fn(96, 96, |x, y| image::Rgb(tone(x, y))).save(&at).unwrap();
            at
        };
        let real: Vec<PathBuf> = ["a.png", "b.png", "c.png"].map(|n| picture(n, |x, y| [(x * 2) as u8, 90, (y * 2) as u8])).into();
        let dark = picture("dark.png", |_, _| [2, 2, 2]);
        let look = |p: &Path| Block::Image { media_type: "image/png".into(), data: String::new(), source: p.display().to_string(), width: 96, height: 96 };
        let held = std::sync::Mutex::new(Some(Held::new("lamps", real.clone(), true)));
        let go = |url: &str| own_look(&held, "Browser", &json!({"action": "batch", "params": {"steps": [{"action": "navigate", "params": {"url": url}}]}}), None);
        let shot = |p: &Path| own_look(&held, "Browser", &json!({"action": "shot"}), Some(&look(p)));
        go("https://example.com/lamps");
        assert_eq!(shot(&dark), None, "a page of the web is not the agent's work");
        go("http://127.0.0.1:8000/index.html");
        let said = shot(&dark).unwrap();
        assert!(said.contains("100% of it is almost black, of the real ones 0 to ") && said.contains("one even tone"), "{said}");
        assert_eq!(held.lock().unwrap().as_ref().unwrap().result(dir.path()), Some(dark));
        assert_eq!(shot(&real[0]), None, "like the real ones: nothing to say");
    }

    #[test]
    fn the_result_is_what_was_named_or_the_newest_new_picture() {
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n);
        std::fs::write(at("old.png"), "x").unwrap();
        std::fs::File::options().write(true).open(at("old.png")).unwrap().set_modified(SystemTime::now() - Duration::from_secs(900)).unwrap();
        let mut held = Held::new("lamps", vec![at("real.png")], true);
        held.since = SystemTime::now() - Duration::from_secs(60);
        assert_eq!(held.result(dir.path()), None);
        std::fs::write(at("new.png"), "x").unwrap();
        std::fs::write(at("notes.txt"), "x").unwrap();
        assert_eq!(held.result(dir.path()), Some(at("new.png")));
        held.note(&at("real.png"));
        assert_eq!(held.made, None, "an example is not the result");
        std::fs::write(at("mine.png"), "x").unwrap();
        held.note(&at("mine.png"));
        assert_eq!(held.result(dir.path()), Some(at("mine.png")));
    }
}
