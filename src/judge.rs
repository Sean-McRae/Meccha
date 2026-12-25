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
}

impl Held {
    pub fn new(what: &str, examples: Vec<PathBuf>, alike: bool) -> Held {
        Held { what: what.to_string(), examples, alike, since: SystemTime::now(), made: None }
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
        if let Some(made) = self.made.as_ref().filter(|m| m.is_file()) {
            return Some(made.clone());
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
    stale: usize,
    last: Option<u64>,
    /// A copy of the best version, and what a person sees of it.
    best: Option<(PathBuf, PathBuf)>,
}

impl Rounds {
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
const ANSWER: &str = "\nThen say what gives it away, biggest first, each as something its maker could change: which part, what is there now, what the real ones have there instead. Be concrete about shapes, tones and positions.\nAnswer with JSON only: {\"odd\": 3, \"sure\": 0 to 100, \"why\": [{\"part\": \"…\", \"now\": \"…\", \"real\": \"…\"}]}";

fn read(reply: &str) -> Option<(usize, u64, Vec<String>)> {
    let after = reply.rsplit_once("</think>").map_or(reply, |(_, r)| r);
    let (s, e) = after.find('{').zip(after.rfind('}')).filter(|(s, e)| s < e)?;
    let v: Value = serde_json::from_str(&after[s..=e]).ok()?;
    let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.trim_matches(|c: char| !c.is_ascii_digit()).parse().ok());
    let why = v["why"].as_array().into_iter().flatten().filter_map(|w| {
        let of = |k: &str| w[k].as_str().unwrap_or("").trim().to_string();
        match w.as_str() {
            Some(text) => Some(text.trim().to_string()),
            None => (!of("part").is_empty()).then(|| format!("{}: {}. The real ones: {}", of("part"), of("now").trim_end_matches('.'), of("real"))),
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
        let request = ChatRequest::new(model, CLOSER, vec![Message::user_blocks(vec![picture])], Vec::new(), 2_000);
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

/// A copy of a version and of what is seen of it, so nothing good is lost.
fn keep(ctx: &ToolContext, file: &Path, seen: &Path, count: usize) -> Option<(PathBuf, PathBuf)> {
    let dir = crate::tools::pictures::folder(ctx, "versions").ok()?;
    let name = file.file_name()?.to_string_lossy();
    let (copy, look) = (dir.join(format!("{:02}-{name}", count + 1)), dir.join(format!("{:02}-seen.png", count + 1)));
    std::fs::copy(file, &copy).ok()?;
    std::fs::copy(seen, &look).ok()?;
    Some((copy, look))
}

/// Show a judge the current result among the real ones. `None` when there is
/// nothing to judge, or this version was judged before.
pub async fn judge(ctx: &ToolContext, model: &str, rounds: &mut Rounds) -> Option<Verdict> {
    let held = ctx.state.held.lock().unwrap().clone().filter(|h| h.examples.len() >= 3)?;
    let cwd = ctx.cwd.clone();
    let (examples, alike, before) = (held.examples.clone(), held.alike, rounds.last);
    let (file, print) = tokio::task::spawn_blocking(move || {
        let file = held.result(&cwd)?;
        let print = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            std::fs::read(&file).ok()?.hash(&mut hasher);
            hasher.finish()
        };
        if before == Some(print) {
            return None;
        }
        Some((file, print))
    }).await.ok()??;
    let (picture, _kept) = seen(ctx, &file).await?;
    let (real, shown) = (examples.clone(), picture.clone());
    let rows = tokio::task::spawn_blocking(move || {
        let seed = SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |t| t.as_nanos() as u64);
        (0..2u64).filter_map(|n| meccha_compare::blind_row(&examples, &picture, seed.wrapping_add(n)).ok()).collect::<Vec<_>>()
    }).await.ok()?;
    let system = format!("{}{ANSWER}", if alike { ALIKE } else { OF_A_KIND });
    let mut verdict = Verdict { file, print, picked: false, sure: 0, why: Vec::new(), against_best: Step::First };
    let mut asked = 0;
    // Once can be luck: only a result nobody picks out twice has passed.
    for (row, place) in rows {
        let picture = crate::tools::paint::attach(row.picture?, "the row".into())?;
        let request = ChatRequest::new(model, &system, vec![Message::user_blocks(vec![Block::Text { text: row.text }, picture])], Vec::new(), 2_500);
        let Ok(Ok(reply)) = tokio::time::timeout(TIME, ctx.runtime.provider.complete(&request)).await else { continue };
        let Some((odd, sure, why)) = read(&reply.text()) else { continue };
        asked += 1;
        if odd == place {
            verdict = Verdict { picked: true, sure, why, ..verdict };
            break;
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
    rounds.settle(verdict.against_best, keep(ctx, &verdict.file, &shown, rounds.count));
    let name = crate::tools::fs_tools::rel_display(&ctx.cwd, &verdict.file);
    ctx.state.memory.note_outcome(&format!("Blind judge of {name}"), !verdict.picked, "");
    Some(verdict)
}

/// The judge's words as the next piece of work, with the row to see it by.
pub async fn feedback(ctx: &ToolContext, verdict: &Verdict, rounds: &Rounds) -> Message {
    let examples = ctx.state.held.lock().unwrap().as_ref().map(|h| h.examples.clone()).unwrap_or_default();
    let name = crate::tools::fs_tools::rel_display(&ctx.cwd, &verdict.file);
    let why = if verdict.why.is_empty() { "- (no reasons given: look for yourself)".to_string() } else { verdict.why.iter().map(|w| format!("- {w}")).collect::<Vec<_>>().join("\n") };
    let since = match (verdict.against_best, &rounds.best) {
        (Step::Closer, _) => " This version is closer than the one before: go on this way.".to_string(),
        (Step::Worse, Some((copy, _))) => format!(" This version is further away than an earlier one, kept as {}: go back to that one and change something else.", copy.display()),
        (Step::Even, Some((copy, _))) => format!(" This version is no closer than the best before it ({}): small changes no longer help, so change how the weakest part is made.", copy.display()),
        _ => String::new(),
    };
    let mut content = vec![Block::Text { text: format!(
        "{OPEN}\nBefore this is handed over, somebody who had seen neither it nor this conversation was shown {name} among the real examples, unlabelled. They picked it out ({}% sure). What gave it away, biggest first:\n{why}\n\nAttached: real ones, yours at the right end. The judge may be wrong about a detail, so look yourself, but what they see at once everybody sees. Take the biggest difference first. Look at that one part in several real ones, enlarged or opened, until you can say how it is made there; redo that part in yours the same way; hold the two next to each other; then the next part. If the way you make it cannot reach that finish, change the way. Keep the result in {name}.{since}\n</blind_judge>",
        verdict.sure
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
