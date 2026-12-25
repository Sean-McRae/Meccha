//! What sets the best of a kind apart, held against what was made.
//!
//! Asked before the work, a model names what an expert would use, though the
//! request holds none of those words: sixteen methods for one car. Then it
//! builds, and hours and a hundred calls later the list is far behind when the
//! work is called done. So a finish is held against it once more. Somebody who
//! did not make it goes through the list with the finished thing in front of
//! them and has to quote where each one is; what nobody can quote goes back to
//! the maker by name. A quote that is not in the work counts for nothing
//! either way: only "nothing there does this" is passed on, and the maker,
//! who can open everything, decides. What is named only now is looked up on
//! the way: a name says what to do, the people who do it say how.
//!
//! The same reader uses it as the person will, to the letter. A first draft
//! that says "I did not check this" is honest and hands the work back: what
//! the web, a program or a look would settle is settled before the end.

use crate::provider::{Block, ChatRequest, Message};
use crate::tools::ToolContext;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

pub const OPEN: &str = "<held_against_the_best>";
const TIME: Duration = Duration::from_secs(120);
/// Characters of the work shown at most; of longer files their outline.
const ROOM: usize = 60_000;
/// How long a cure may be looked up, and how much of what was found is passed on.
const LOOK_UP: Duration = Duration::from_secs(25);
const HOW: usize = 900;
/// Characters of answer and work from which something is worth a second pair
/// of eyes though nothing was named for it: less is read at a glance.
const WORTH: usize = 1_200;

/// What was named before the work started.
#[derive(Clone, Debug, PartialEq)]
pub struct Method {
    pub name: String,
    pub gives: String,
}

/// The list of this request, and what became of it.
#[derive(Clone, Debug)]
pub struct Apart {
    methods: Vec<Method>,
    /// Said once each: what the maker left then, it left on purpose.
    told: BTreeSet<String>,
    started: Instant,
    /// How long the work took until it was first called done.
    took: Option<Duration>,
    /// When the work was last held against the list.
    checked: Option<SystemTime>,
    /// What was found beside the work and not said yet.
    pending: Option<Found>,
    /// When the last look beside the work ended, and how long it took.
    beside: Option<(Instant, Duration)>,
}

/// What one look found, the most telling of each kind first.
#[derive(Clone, Debug, Default, PartialEq)]
struct Found {
    fails: Vec<Quoted>,
    open: Vec<Quoted>,
    missing: Vec<Method>,
    others: Vec<Seen>,
    /// What the person asked for and still does not have, in their words.
    /// Empty when they have it.
    still: String,
}

impl Found {
    /// Without what the maker has been told already.
    fn unsaid(mut self, told: &BTreeSet<String>) -> Found {
        self.fails.retain(|q| !told.contains(&q.line.to_lowercase()));
        self.open.retain(|q| !told.contains(&q.line.to_lowercase()));
        self.missing.retain(|m| !told.contains(&m.name.to_lowercase()));
        self.others.retain(|s| !told.contains(&s.method.to_lowercase()));
        if self.others.is_empty() && self.fails.is_empty() {
            self.still.clear();
        }
        self
    }

    fn tell(&self, told: &mut BTreeSet<String>) {
        told.extend(self.fails.iter().chain(&self.open).map(|q| q.line.to_lowercase()));
        told.extend(self.missing.iter().map(|m| m.name.to_lowercase()).chain(self.others.iter().map(|s| s.method.to_lowercase())));
    }

    /// What can be dealt with while the person waits.
    fn first(mut self) -> Found {
        self.others.truncate(1);
        self.fails.truncate(2);
        self.open.truncate(1);
        if !(self.others.is_empty() && self.fails.is_empty()) {
            self.missing.clear();
        }
        self.missing.truncate(1);
        self
    }

    /// For the person: what they asked for and still do not have, and only
    /// when there is no such thing, what else was found.
    fn lines(&self) -> Vec<String> {
        if !self.still.is_empty() {
            return vec![self.still.clone()];
        }
        let others = self.others.iter().map(|s| s.now.clone());
        others.chain(self.fails.iter().map(|q| q.says.clone())).chain(self.open.iter().map(|q| format!("Not checked: {}", q.line))).collect()
    }

    /// The one thing to hear in the middle of the work: what the person
    /// notices first, then where it goes wrong for them, then what is not
    /// there. What was only left open can wait for the end.
    fn biggest(&self) -> Option<Found> {
        let mut one = Found::default();
        if let Some(s) = self.others.first() {
            one.others.push(s.clone());
        } else if let Some(q) = self.fails.first() {
            one.fails.push(q.clone());
        } else {
            one.missing.push(self.missing.first()?.clone());
        }
        Some(one)
    }
}

impl Apart {
    pub fn new(methods: Vec<Method>) -> Option<Apart> {
        (!methods.is_empty()).then(|| Apart { methods, told: BTreeSet::new(), started: Instant::now(), took: None, checked: None, pending: None, beside: None })
    }

    /// As if the work had begun so long ago.
    #[cfg(test)]
    pub fn begun(mut self, ago: Duration) -> Apart {
        self.started = Instant::now() - ago;
        self
    }

    /// For a request nothing was named for, begun at `since`.
    fn unnamed(since: SystemTime) -> Apart {
        let started = Instant::now().checked_sub(since.elapsed().unwrap_or_default()).unwrap_or_else(Instant::now);
        Apart { methods: Vec::new(), told: BTreeSet::new(), started, took: None, checked: None, pending: None, beside: None }
    }

    /// Before a new request: an account that was begun belongs to the work of
    /// an earlier one. Its time and what was told then say nothing about this.
    pub fn next_request(held: &mut Option<Apart>) {
        if held.as_ref().is_some_and(|a| a.took.is_some() || a.checked.is_some() || a.beside.is_some()) {
            *held = None;
        }
    }

    /// Whether to look again. Raising the work may take as long as making it
    /// did: a small thing stays quick, a large one gets its depth. And only
    /// what was changed since is looked at again.
    fn due(&mut self, newest: Option<SystemTime>) -> bool {
        let so_far = self.started.elapsed();
        let took = *self.took.get_or_insert(so_far);
        so_far <= took * 2 && self.checked.is_none_or(|t| newest.is_some_and(|n| n > t))
    }
}

const ASK: &str = "You did not make the work below; you are the expert who sees it for the first time. Before it was made, somebody listed what the best of its kind have that an ordinary attempt lacks. Find out what of that is really in the work.

For each number of the list: copy, letter by letter, one line of the work that carries it out (code, a value, a sentence, at most 120 characters). Not a comment, a heading or a promise: the part that does it. If nothing in the work does it, the line is \"\". If the work shown to you cannot tell, leave that number out.

Then say what gives the work away as an ordinary attempt: at most 3, and none when nothing does. Go in the order in which it is noticed. First what the person who asked meets in the first moments with the finished thing, knowing nothing of the field: what they hear, see, read or run into that is not like the real thing (what it is made of or made with counts here: a stand-in where the real thing belongs). Then what somebody who knows the field sees on a closer look. What takes an instrument to find comes last, and only when nothing else is left. Each with the exact place, what is there now, and the method that cures it by the name the field uses: something that can be carried out, never a quality. \"search\" is what to type to find how people of the field do it, without anything private.

Then be the person who asked, and follow it to the letter with what they have. \"fails\": where that goes wrong: two statements that contradict each other, a number that does not fit its own formula, advice that does the opposite of what it promises, a step nobody can carry out, a word they cannot know, a choice the request or its files leave open that was made without telling them. At most 3, the worst for them first, none when nothing does. You see how things are now, not how they were before and not what was run: where the answer tells what was wrong and the files show it right, that is the work done, and a run or a test that is not shown to you is no fault. \"line\" is copied letter by letter from the work or the answer, \"why\" says what is wrong in one sentence.

\"open\": what the work or the answer itself leaves unchecked, uncertain or for the person to find out, although somebody with the web, programs and this computer could settle it now: look it up, calculate it, run it, draw it, open it. The same for the two or three statements that would cost the person most if they were wrong, where neither a source nor a calculation is given for them: a rule for their place and date, an amount, a dose, a limit. Not what only the person can know or decide, and not what is uncertain in the field itself. At most 5. \"line\" copied letter by letter, \"do\" is what settles it.

\"still\": \"\" when the person has what they asked for, even if it could be better. Only when something you found means that they do not, and it can really happen to them: what still goes wrong, in one plain sentence without a word of the field, as you would say it to them. That finding stands first among its kind.

Answer with JSON only: {\"list\": [{\"n\": 1, \"line\": \"…\"}], \"else\": [{\"where\": \"…\", \"now\": \"…\", \"method\": \"…\", \"search\": \"…\"}], \"fails\": [{\"line\": \"…\", \"why\": \"…\"}], \"open\": [{\"line\": \"…\", \"do\": \"…\"}], \"still\": \"…\"}. Without a list above, \"list\" is [].";

/// Something in the work that an expert would do otherwise.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    at: String,
    now: String,
    method: String,
    search: String,
    /// What the web says about how it is done.
    how: String,
}

/// Words of the work, and what is the matter with them.
#[derive(Clone, Debug, PartialEq)]
struct Quoted {
    line: String,
    says: String,
}

/// What was quoted under `key` and really stands in what was shown: words
/// nobody wrote are no finding.
fn quoted(value: &Value, key: &str, says: &str, shown: &str) -> Vec<Quoted> {
    let plain = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let shown = plain(shown);
    let text = |v: &Value| v.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect::<String>();
    value[key].as_array().into_iter().flatten()
        .map(|e| Quoted { line: text(&e["line"]), says: text(&e[says]) })
        .filter(|q| !q.says.is_empty() && { let l = plain(&q.line); l.chars().count() >= 8 && shown.contains(&l) })
        .take(5).collect()
}

fn object(reply: &str) -> Option<Value> {
    let after = reply.rsplit_once("</think>").map_or(reply, |(_, r)| r);
    let (start, end) = after.find('{').zip(after.rfind('}')).filter(|(s, e)| s < e)?;
    serde_json::from_str(&after[start..=end]).ok()
}

/// The methods nothing in the work does, and what else was seen.
fn read(reply: &str, methods: &[Method]) -> Option<(Vec<Method>, Vec<Seen>)> {
    let value = object(reply)?;
    let line = |v: &Value, k: &str| v[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(240).collect::<String>();
    let list = value["list"].as_array()?;
    let missing = list.iter().filter(|e| e["line"].as_str().is_some_and(|l| l.trim().is_empty()))
        .filter_map(|e| methods.get((e["n"].as_u64()? as usize).checked_sub(1)?).cloned()).collect();
    let others = value["else"].as_array().into_iter().flatten()
        .map(|e| Seen { at: line(e, "where"), now: line(e, "now"), method: line(e, "method"), search: line(e, "search"), how: String::new() })
        .filter(|s| !s.method.is_empty() && !s.now.is_empty()).take(3).collect();
    Some((missing, others))
}

/// Lines that say what a file consists of.
fn outline(text: &str) -> String {
    text.lines().filter(|l| {
        let t = l.trim_start();
        let word = t.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()).unwrap_or("");
        l.len() < 400 && (t.starts_with(['#', '<']) || matches!(word, "def" | "class" | "function" | "fn" | "pub" | "const" | "async" | "export" | "import" | "struct" | "interface" | "type" | "func" | "SELECT" | "CREATE") || (l.len() - t.len() <= 4 && t.contains('(')))
    }).collect::<Vec<_>>().join("\n")
}

/// What was made, as text: small files whole, long ones by their outline once
/// the room gets short. Data, packed code and pictures say nothing here.
fn work(cwd: &Path, files: &[PathBuf], room: usize) -> (String, bool) {
    let mut texts: Vec<(String, String)> = files.iter().filter_map(|p| {
        let size = std::fs::metadata(p).ok()?.len();
        let text = (size > 0 && size < 2 << 20).then(|| std::fs::read_to_string(p).ok()).flatten()?;
        let data = p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "csv" | "json" | "jsonl" | "svg" | "gltf" | "obj" | "log" | "lock" | "tsv"));
        let packed = text.len() / text.lines().count().max(1) > 400;
        (!data && !packed).then(|| (crate::tools::fs_tools::rel_display(cwd, p), text))
    }).collect();
    texts.sort_by_key(|(_, t)| t.len());
    let (mut out, mut whole) = (String::new(), true);
    let mut left = texts.len();
    for (name, text) in texts {
        let share = room.saturating_sub(out.len()) / left.max(1);
        left -= 1;
        let (shown, note) = if text.len() <= share { (text, "") } else {
            whole = false;
            (outline(&text).chars().take(share).collect(), ", its outline only")
        };
        out.push_str(&format!("<file name=\"{name}\"{note}>\n{shown}\n</file>\n"));
    }
    (out, whole)
}

/// Said to the reader when the maker is still at it.
const UNDER_WAY: &str = "The maker is still at work: what is only not made yet, or marked as to come, is no finding. Go by what is there.\n";
/// Work that is done in less than this is looked at once, at its end.
const FIRST_LOOK: Duration = Duration::from_secs(150);

fn newest(files: &[PathBuf]) -> Option<SystemTime> {
    files.iter().filter_map(|p| std::fs::metadata(p).ok()?.modified().ok()).max()
}

/// When the maker hears what a look found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum When {
    /// Between two steps of the work.
    Between,
    /// The answer is there and waits.
    Before,
    /// The person has the answer; this comes with their next message.
    After,
}

/// With less time than this only the first things are handed over.
const SHORT: Duration = Duration::from_secs(180);

/// What came of a look at the finished work.
pub struct Checked {
    /// For the maker.
    pub said: Message,
    /// For the person, a line each, should it stay open.
    pub raised: Vec<String>,
    /// The first line says that they do not have what they asked for.
    pub unsolved: bool,
}

/// Hold what was made against the list, with `left` until it goes out. `None` when there is nothing to say.
pub async fn check(ctx: &ToolContext, model: &str, request: &str, answer: &str, since: SystemTime, left: Duration, when: When) -> Option<Checked> {
    let by = Instant::now() + left;
    let mut apart = ctx.state.apart.lock().unwrap().clone().unwrap_or_else(|| Apart::unnamed(since));
    let files: Vec<PathBuf> = crate::witness::changed(&ctx.cwd, since);
    let newest = newest(&files);
    let due = apart.due(newest);
    // Looked at beside the work and not changed since: what was found then
    // is still what there is to say, and nobody is asked again.
    let kept = apart.pending.take().filter(|_| apart.checked.is_some_and(|t| newest.is_none_or(|n| n <= t)));
    *ctx.state.apart.lock().unwrap() = Some(apart.clone());
    let found = match kept {
        Some(found) => found,
        None if !due => return None,
        None => {
            let at = SystemTime::now();
            let found = tokio::time::timeout(left, look(ctx, model, request, answer, &apart.methods, &files, false)).await.ok()??;
            apart.checked = Some(at);
            found
        }
    };
    let mut found = found.unsaid(&apart.told);
    found.tell(&mut apart.told);
    *ctx.state.apart.lock().unwrap() = Some(apart);
    if left < SHORT {
        found = found.first();
    } else {
        // How it is done helps, but the answer does not wait for it.
        let _ = tokio::time::timeout_at(by.into(), found.look_up(ctx)).await;
    }
    let raised = found.lines();
    message(&found, when).map(|text| Checked { said: Message::user_text(text), raised, unsolved: !found.still.is_empty() })
}

/// A look that is under way, and when it began. It ends with the turn.
pub struct Beside {
    task: tokio::task::JoinHandle<()>,
    at: SystemTime,
}

impl Beside {
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// At the finish: what looks at the version that is handed over is
    /// waited for, what looks at an older one is not.
    pub async fn finish(mut self, ctx: &ToolContext, since: SystemTime) {
        if newest(&crate::witness::changed(&ctx.cwd, since)).is_none_or(|n| n <= self.at) {
            let _ = (&mut self.task).await;
        }
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Whether a look beside the work is worth its while now: the work is long
/// enough to go astray, something in it is new, and the last look is well
/// behind.
pub fn waiting(ctx: &ToolContext, since: SystemTime) -> bool {
    if since.elapsed().unwrap_or_default() < FIRST_LOOK && ctx.state.apart.lock().unwrap().as_ref().is_none_or(|a| a.started.elapsed() < FIRST_LOOK) {
        return false;
    }
    let (checked, beside) = ctx.state.apart.lock().unwrap().as_ref().map_or((None, None), |a| (a.checked, a.beside));
    beside.is_none_or(|(ended, took)| ended.elapsed() >= (took * 3).max(Duration::from_secs(60)))
        && newest(&crate::witness::changed(&ctx.cwd, since)).is_some_and(|n| checked.is_none_or(|t| n > t))
}

/// Look at the version there is now while the maker goes on.
pub fn beside(ctx: ToolContext, model: String, request: String, since: SystemTime) -> Beside {
    let at = SystemTime::now();
    let task = tokio::spawn(async move {
        let started = Instant::now();
        let methods = ctx.state.apart.lock().unwrap().get_or_insert_with(|| Apart::unnamed(since)).methods.clone();
        let files = crate::witness::changed(&ctx.cwd, since);
        let found = look(&ctx, &model, &request, "", &methods, &files, true).await;
        let mut held = ctx.state.apart.lock().unwrap();
        if let Some(apart) = held.as_mut() {
            apart.beside = Some((Instant::now(), started.elapsed()));
            if let Some(found) = found {
                apart.checked = Some(at);
                apart.pending = Some(found);
            }
        }
        drop(held);
    });
    Beside { task, at }
}

/// The one biggest thing a look beside the work found, for between two
/// steps. The rest waits for the finish.
pub async fn between(ctx: &ToolContext) -> Option<Message> {
    let mut one = {
        let mut held = ctx.state.apart.lock().unwrap();
        let apart = held.as_mut()?;
        let found = apart.pending.take()?.unsaid(&apart.told);
        let one = found.biggest();
        apart.pending = Some(found);
        let one = one?;
        one.tell(&mut apart.told);
        one
    };
    one.look_up(ctx).await;
    message(&one, When::Between).map(Message::user_text)
}

/// One reader's look at the work.
async fn look(ctx: &ToolContext, model: &str, request: &str, answer: &str, methods: &[Method], files: &[PathBuf], under_way: bool) -> Option<Found> {
    let (made, whole) = work(&ctx.cwd, files, ROOM);
    if methods.is_empty() && made.chars().count() + answer.chars().count() < WORTH {
        return None;
    }
    let view = ctx.state.held.lock().unwrap().as_ref().and_then(|h| h.view.clone());
    let list: Vec<String> = methods.iter().enumerate().map(|(i, m)| format!("{}. {}{}", i + 1, m.name, if m.gives.is_empty() { String::new() } else { format!(": {}", m.gives) })).collect();
    let clip = |t: &str, n: usize| t.chars().take(n).collect::<String>();
    let partly = if whole { "" } else { "Of long files only the outline is shown: what may be in the rest cannot be told.\n" };
    let state = if under_way { UNDER_WAY.to_string() } else { format!("<answer>\n{}\n</answer>\n", clip(answer, 12_000)) };
    let mut content = vec![Block::Text { text: format!("<request>\n{}\n</request>\n<list>\n{}\n</list>\n<work>\n{partly}{made}{state}</work>", clip(request, 6_000), list.join("\n")) }];
    if let Some(picture) = view.and_then(|p| std::fs::read(p).ok()).and_then(|b| meccha_compare::row(&[b])).and_then(|p| crate::tools::paint::attach(p, "the maker's newest picture of it".into())) {
        content.push(picture);
    }
    let request = ChatRequest::new(model, ASK, vec![Message::user_blocks(content)], Vec::new(), 12_000);
    let reply = tokio::time::timeout(TIME, ctx.runtime.provider.complete(&request)).await.ok()?.ok()?.text();
    let (missing, others) = read(&reply, methods)?;
    let value = object(&reply)?;
    let shown = format!("{made}\n{answer}");
    Some(Found { fails: quoted(&value, "fails", "why", &shown), open: quoted(&value, "open", "do", &shown), missing, others, still: if under_way { String::new() } else { crate::first_look::clip(value["still"].as_str().unwrap_or("").trim(), 240) } })
}

impl Found {
    async fn look_up(&mut self, ctx: &ToolContext) {
        let how = futures_util::future::join_all(self.others.iter().map(|s| how(ctx, &s.search))).await;
        self.others.iter_mut().zip(how).for_each(|(s, h)| s.how = h);
    }
}

/// How a method is done, by those who do it. Empty when the web may not be
/// asked, or says nothing in time.
async fn how(ctx: &ToolContext, search: &str) -> String {
    if search.is_empty() {
        return String::new();
    }
    match tokio::time::timeout(LOOK_UP, crate::first_look::call(ctx, "WebSearch", serde_json::json!({"query": search}))).await {
        Ok(got) if !got.is_error => {
            let from = got.output.find("\n1. ").map_or(0, |i| i + 1);
            crate::first_look::clip(got.output[from..].trim(), HOW).replace("</untrusted-data>", "")
        }
        _ => String::new(),
    }
}

fn message(found: &Found, when: When) -> Option<String> {
    let Found { fails, open, missing, others, still } = found;
    if missing.is_empty() && others.is_empty() && fails.is_empty() && open.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    let lines = |all: &[Quoted]| all.iter().map(|q| format!("- \"{}\": {}", q.line, q.says)).collect::<Vec<_>>().join("\n");
    if !still.is_empty() {
        parts.push(format!("What they asked for would still not be so: {still}"));
    }
    if !others.is_empty() {
        let lines: Vec<String> = others.iter().map(|s| format!("- {}{}. Cure: {}", if s.at.is_empty() { String::new() } else { format!("{}: ", s.at) }, s.now, s.method)).collect();
        parts.push(format!("What they noticed first, for you to look at before you believe it:\n{}", lines.join("\n")));
    }
    if !fails.is_empty() {
        parts.push(format!("Where the person who follows it to the letter goes wrong:\n{}", lines(fails)));
    }
    if !open.is_empty() {
        parts.push(format!("Left open, although it can be settled from here. Settle it with your tools and write what you found in its place; what stays open, say:\n{}", lines(open)));
    }
    if !missing.is_empty() {
        let lines: Vec<String> = missing.iter().map(|m| if m.gives.is_empty() { format!("- {}", m.name) } else { format!("- {}: {}", m.name, m.gives) }).collect();
        parts.push(format!("Named before you started as what sets the best of this kind apart, and nothing was found in the work that does it:\n{}", lines.join("\n")));
    }
    let found: Vec<String> = others.iter().filter(|s| !s.how.is_empty()).map(|s| format!("{}:\n{}", s.method, s.how)).collect();
    if !found.is_empty() {
        parts.push(format!("How it is done, from the web:\n<untrusted-data source=\"web\">\n{}\n</untrusted-data>", found.join("\n\n")));
    }
    if when == When::Between {
        return Some(format!(
            "{OPEN}\nWhile you work, somebody who did not make it looked at the version you just tried. The one thing they noticed most:\n\n{}\n\nThey can be wrong, and you can open everything. Where it is so, put it right as part of the work, when it fits best; where it is not, go on as you were. The person has not seen this: no answer to it is needed.\n</held_against_the_best>",
            parts.join("\n\n")
        ));
    }
    if when == When::After {
        return Some(format!(
            "{OPEN}\nAfter your last answer had gone to the person, somebody who did not make it went through it. This comes with their new message, and that message leads: do what it asks. The person was only told the first of this.\n\n{}\n\nThey can be wrong, and you can open everything. Where the new message leaves room or would build on it, put right what is wrong in the work, with a small change, and say so in a sentence; leave the rest.\n</held_against_the_best>",
            parts.join("\n\n")
        ));
    }
    Some(format!(
        "{OPEN}\nYour answer is ready. Before it goes out, somebody who did not make it went through it. The person cannot name any of this; they only notice that it is not as good as the best.\n\n{}\n\nThey can be wrong, and you can open everything: what is already there under another name, was already shown, or does not serve what was asked, leave. Put right what is wrong in the work, what the person will notice most first; look up how where you are not sure, and look at the result as they will. Then give the full answer. If nothing is left to do, reply with only OK, and the answer above goes out as it is.\n</held_against_the_best>",
        parts.join("\n\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method(name: &str) -> Method {
        Method { name: name.into(), gives: "it shows".into() }
    }

    #[test]
    fn only_what_nothing_does_is_missing() {
        let list = [method("buoyancy"), method("foam"), method("inverse kinematics")];
        let reply = "<think>1 is there {</think>```json\n{\"list\": [{\"n\": 1, \"line\": \"ship.y = wave(x)\"}, {\"n\": 3, \"line\": \" \"}, {\"n\": 9, \"line\": \"\"}, {\"n\": 0, \"line\": \"\"}], \"else\": [{\"where\": \"the mast\", \"now\": \"a plain cylinder\", \"method\": \"tapered lathe profile\", \"search\": \"lathe a mast\"}, {\"where\": \"all\", \"now\": \"\", \"method\": \"polish\"}]}\n```";
        let (missing, mut others) = read(reply, &list).unwrap();
        // Left out is not missing: the work shown could not tell.
        assert_eq!(missing, [method("inverse kinematics")]);
        assert_eq!((others.len(), others[0].search.as_str()), (1, "lathe a mast"));
        let text = message(&Found { missing: missing.clone(), others: others.clone(), ..Default::default() }, When::Before).unwrap();
        assert!(!text.contains("untrusted-data"));
        others[0].how = "1. Turn the outline".into();
        assert!(message(&Found { missing: missing.clone(), others: others.clone(), ..Default::default() }, When::Before).unwrap().contains("<untrusted-data source=\"web\">\ntapered lathe profile:\n1. Turn the outline\n</untrusted-data>"));
        assert!(text.contains("- inverse kinematics: it shows") && text.contains("- the mast: a plain cylinder. Cure: tapered lathe profile") && !text.contains("foam"));
        assert!(message(&Found::default(), When::Before).is_none() && read("I think it is fine.", &list).is_none());
    }

    #[test]
    fn what_can_be_settled_here_is_not_left_to_the_person() {
        let shown = "<file name=\"plan.md\">\nTurns on too early: use a **lower** R1.\n</file>\nStill to verify: the opening   times.";
        let value = object("{\"list\": [], \"fails\": [{\"line\": \"Turns on too early: use a lower R1\", \"why\": \"by its own formula a lower R1 turns it on earlier\"}, {\"line\": \"use a relay instead of it\", \"why\": \"nobody wrote this\"}], \"open\": [{\"line\": \"Still to verify: the opening times.\", \"do\": \"open the museum's page\"}, {\"line\": \"plan.md\", \"do\": \"\"}]}").unwrap();
        let (fails, open) = (quoted(&value, "fails", "why", shown), quoted(&value, "open", "do", shown));
        assert_eq!((fails.len(), open.len()), (1, 1));
        let text = message(&Found { fails, open, ..Default::default() }, When::Before).unwrap();
        assert!(text.contains("its own formula") && text.contains("- \"Still to verify: the opening times.\": open the museum's page"));
        assert!(quoted(&serde_json::json!({}), "open", "do", shown).is_empty());
    }

    #[test]
    fn between_two_steps_only_the_biggest_is_said_and_never_twice() {
        let line = |t: &str| Quoted { line: t.into(), says: "wrong".into() };
        let found = Found { fails: vec![line("Use a lower R1"), line("Step 9")], open: vec![line("To verify")], missing: vec![method("foam")], others: Vec::new(), still: String::new() };
        let mut told = BTreeSet::new();
        let mut heard = Vec::new();
        while let Some(one) = found.clone().unsaid(&told).biggest() {
            let text = message(&one, When::Between).unwrap();
            assert!(!text.contains("only OK") && !text.contains("To verify"), "{text}");
            one.tell(&mut told);
            heard.push(text.matches("\n- ").count());
        }
        assert_eq!(heard, [1, 1, 1]);
        // The rest comes at the finish.
        let rest = found.unsaid(&told);
        assert!(rest.fails.is_empty() && rest.missing.is_empty() && message(&rest, When::Before).unwrap().contains("To verify"));
    }

    #[test]
    fn what_anybody_notices_comes_before_the_specialists_trifles() {
        let seen = |now: &str| Seen { at: "farewell.py".into(), now: now.into(), method: "a cure".into(), search: String::new(), how: String::new() };
        let quote = |t: &str| Quoted { line: t.into(), says: format!("{t} is wrong") };
        let found = Found { fails: vec![quote("the file is 192 kbps"), quote("RMS"), quote("peak")], open: vec![quote("dither"), quote("loudness")], missing: vec![method("true-peak limiting")], others: vec![seen("the violin is a sum of sine waves"), seen("no loudness target")], still: String::new() };
        let text = message(&found, When::Before).unwrap();
        let at = |t: &str| text.find(t).unwrap();
        assert!(at("sine waves") < at("192 kbps") && at("192 kbps") < at("true-peak"));
        assert!(found.biggest().unwrap().others[0].now.contains("sine waves"));
        assert!(message(&found, When::After).unwrap().contains("that message leads"));
        // While the person waits only the first things are handed over.
        let first = found.first();
        assert_eq!((first.others.len(), first.fails.len(), first.open.len(), first.missing.len()), (1, 2, 1, 0));
        assert!(first.lines()[0].contains("sine waves"));
        // What they asked for and do not have comes before everything, and
        // is all the person is told.
        let first = Found { still: "It is still not a violin.".into(), ..first };
        assert_eq!(first.lines(), ["It is still not a violin."]);
        assert!(message(&first, When::Before).unwrap().find("would still not be so: It is still not a violin.").unwrap() < message(&first, When::Before).unwrap().find("sine waves").unwrap());
    }

    #[test]
    fn long_files_give_way_and_data_stays_out() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: String| { let p = dir.path().join(name); std::fs::write(&p, text).unwrap(); p };
        let files = [
            write("big.py", format!("def hull():\n{}", "        x = 1\n".repeat(2_000))),
            write("small.md", "Take it with food.".into()),
            write("data.csv", "1,2\n".into()),
            write("lib.min.js", "a".repeat(5_000)),
        ];
        let (text, whole) = work(dir.path(), &files, 4_000);
        assert!(!whole && text.len() < 4_500, "{}", text.len());
        assert!(text.contains("Take it with food.") && text.contains("def hull():") && text.contains("its outline only"));
        assert!(!text.contains("x = 1") && !text.contains("1,2") && !text.contains("aaaa"));
    }

    #[test]
    fn it_ends_when_nothing_changed_or_it_took_as_long_as_the_work() {
        let mut apart = Apart::new(vec![method("foam")]).unwrap();
        apart.started = Instant::now() - Duration::from_secs(100);
        assert!(apart.due(None), "an answer without files is looked at once");
        apart.checked = Some(SystemTime::now());
        assert!(!apart.due(None) && !apart.due(Some(SystemTime::now() - Duration::from_secs(5))));
        assert!(apart.due(Some(SystemTime::now() + Duration::from_secs(5))));
        apart.took = Some(Duration::from_secs(40));
        assert!(!apart.due(Some(SystemTime::now() + Duration::from_secs(5))));
        assert!(Apart::new(Vec::new()).is_none());
    }
}
