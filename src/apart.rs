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
}

impl Apart {
    pub fn new(methods: Vec<Method>) -> Option<Apart> {
        (!methods.is_empty()).then(|| Apart { methods, told: BTreeSet::new(), started: Instant::now(), took: None, checked: None })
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

Then say what else gives the work away as an ordinary attempt to somebody who knows the field: at most 3, the most telling first, and none when nothing does. Each with the exact place, what is there now, and the method that cures it by the name the field uses: something that can be carried out, never a quality. \"search\" is what to type to find how people of the field do it, without anything private.

Answer with JSON only: {\"list\": [{\"n\": 1, \"line\": \"…\"}], \"else\": [{\"where\": \"…\", \"now\": \"…\", \"method\": \"…\", \"search\": \"…\"}]}";

/// Something in the work that an expert would do otherwise.
#[derive(Debug, PartialEq)]
struct Seen {
    at: String,
    now: String,
    method: String,
    search: String,
    /// What the web says about how it is done.
    how: String,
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

/// Hold what was made against the list. `None` when there is nothing to say.
pub async fn check(ctx: &ToolContext, model: &str, request: &str, answer: &str, since: SystemTime) -> Option<Message> {
    let mut apart = ctx.state.apart.lock().unwrap().clone()?;
    let files: Vec<PathBuf> = crate::witness::changed(&ctx.cwd, since);
    let newest = files.iter().filter_map(|p| std::fs::metadata(p).ok()?.modified().ok()).max();
    let due = apart.due(newest);
    *ctx.state.apart.lock().unwrap() = Some(apart.clone());
    if !due {
        return None;
    }
    let (made, whole) = work(&ctx.cwd, &files, ROOM);
    let view = ctx.state.held.lock().unwrap().as_ref().and_then(|h| h.view.clone());
    let list: Vec<String> = apart.methods.iter().enumerate().map(|(i, m)| format!("{}. {}{}", i + 1, m.name, if m.gives.is_empty() { String::new() } else { format!(": {}", m.gives) })).collect();
    let clip = |t: &str, n: usize| t.chars().take(n).collect::<String>();
    let partly = if whole { "" } else { "Of long files only the outline is shown: what may be in the rest cannot be told.\n" };
    let mut content = vec![Block::Text { text: format!(
        "<request>\n{}\n</request>\n<list>\n{}\n</list>\n<work>\n{partly}{made}<answer>\n{}\n</answer>\n</work>",
        clip(request, 6_000), list.join("\n"), clip(answer, 12_000)
    ) }];
    if let Some(picture) = view.and_then(|p| std::fs::read(p).ok()).and_then(|b| meccha_compare::row(&[b])).and_then(|p| crate::tools::paint::attach(p, "the maker's newest picture of it".into())) {
        content.push(picture);
    }
    let request = ChatRequest::new(model, ASK, vec![Message::user_blocks(content)], Vec::new(), 12_000);
    let reply = tokio::time::timeout(TIME, ctx.runtime.provider.complete(&request)).await.ok()?.ok()?;
    let (missing, others) = read(&reply.text(), &apart.methods)?;
    apart.checked = Some(SystemTime::now());
    let missing: Vec<Method> = missing.into_iter().filter(|m| apart.told.insert(m.name.to_lowercase())).collect();
    let mut others: Vec<Seen> = others.into_iter().filter(|s| apart.told.insert(s.method.to_lowercase())).collect();
    *ctx.state.apart.lock().unwrap() = Some(apart);
    let how = futures_util::future::join_all(others.iter().map(|s| how(ctx, &s.search))).await;
    others.iter_mut().zip(how).for_each(|(s, h)| s.how = h);
    message(&missing, &others).map(Message::user_text)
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

fn message(missing: &[Method], others: &[Seen]) -> Option<String> {
    if missing.is_empty() && others.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    if !missing.is_empty() {
        let lines: Vec<String> = missing.iter().map(|m| if m.gives.is_empty() { format!("- {}", m.name) } else { format!("- {}: {}", m.name, m.gives) }).collect();
        parts.push(format!("Named before you started as what sets the best of this kind apart, and nothing was found in the work that does it:\n{}", lines.join("\n")));
    }
    if !others.is_empty() {
        let lines: Vec<String> = others.iter().map(|s| format!("- {}{}. Cure: {}", if s.at.is_empty() { String::new() } else { format!("{}: ", s.at) }, s.now, s.method)).collect();
        parts.push(format!("What they noticed first, for you to look at before you believe it:\n{}", lines.join("\n")));
    }
    let found: Vec<String> = others.iter().filter(|s| !s.how.is_empty()).map(|s| format!("{}:\n{}", s.method, s.how)).collect();
    if !found.is_empty() {
        parts.push(format!("How it is done, from the web:\n<untrusted-data source=\"web\">\n{}\n</untrusted-data>", found.join("\n\n")));
    }
    Some(format!(
        "{OPEN}\nBefore this goes to the person, somebody who did not make it went through it. The person cannot name any of this; they only notice that it is not as good as the best.\n\n{}\n\nThey can be wrong, and you can open everything: what is already there under another name, or does not serve what was asked, leave. Do the rest, what the person will notice most first; look up how where you are not sure, and look at the result as they will after each. Then give the full answer. If nothing is left to do, reply with only OK, and the answer above goes out as it is.\n</held_against_the_best>",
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
        let text = message(&missing, &others).unwrap();
        assert!(!text.contains("untrusted-data"));
        others[0].how = "1. Turn the outline".into();
        assert!(message(&missing, &others).unwrap().contains("<untrusted-data source=\"web\">\ntapered lathe profile:\n1. Turn the outline\n</untrusted-data>"));
        assert!(text.contains("- inverse kinematics: it shows") && text.contains("- the mast: a plain cylinder. Cure: tapered lathe profile") && !text.contains("foam"));
        assert!(message(&[], &[]).is_none() && read("I think it is fine.", &list).is_none());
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
