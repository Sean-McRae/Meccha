//! Methods that worked: how a piece of work was done when a real check
//! proved it, kept for every model that does similar work later.
//!
//! What one model finds out (where the real thing is, which way works,
//! which does not, how to check) is worth more to the next one than any
//! amount of thinking. So when a turn's checks settle and all pass, the
//! harness writes down what it saw happen: the request, the steps in
//! order, the steps that failed, and what proved the result. No model is
//! asked, so nothing is invented and nobody waits. At the start of similar
//! work the closest one is given with the request, once, as information.
//!
//! It is written as soon as a check has passed, not at the end: work that is
//! broken off has none. Until then it says that its end is not known, and
//! what comes later in the same work takes its place.
//!
//! - Files are `<config dir>/memory/methods/<id>.json`, on this machine only,
//!   with known secrets replaced; `memory.keepMethods: false` turns it off.
//! - Each use is settled by the checks of the turn that had it; one that
//!   was followed by more failures than passes is not offered again.
//! - One written while web or third-party text was in the session is given
//!   as untrusted data, as field notes are.

use super::{write_atomic, Trust};
use crate::provider::{Block, Message};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// Kept at most; the least useful goes first.
const MAX_KEPT: usize = 400;
const MAX_STEPS: usize = 14;
const MAX_DEAD_ENDS: usize = 4;
/// Less work than this has no method worth keeping.
const MIN_STEPS: usize = 3;
/// How much of a request's own words an earlier one must share.
const ALIKE: f64 = 0.45;
pub const OPEN: &str = "<worked_before>";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Method {
    pub id: String,
    pub ts: String,
    pub request: String,
    pub steps: Vec<String>,
    #[serde(default)]
    pub dead_ends: Vec<String>,
    /// What passed.
    pub proof: Vec<String>,
    /// Noted on the way: the work went on after it.
    #[serde(default)]
    pub unfinished: bool,
    #[serde(default)]
    pub seconds: u64,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub trust: Trust,
    /// Later turns that had it: passed and failed.
    #[serde(default)]
    pub helped: u32,
    #[serde(default)]
    pub failed: u32,
}

pub fn root(config_dir: &Path) -> PathBuf {
    config_dir.join("memory/methods")
}

/// Every folder is given what stands here, so codes and passwords go before
/// anything is cut: a cut can part one from the words that give it away.
fn one_line(text: &str, max: usize) -> String {
    let flat = super::codes::for_another_chat(text).split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max { format!("{}…", flat.chars().take(max).collect::<String>()) } else { flat }
}

fn words(text: &str) -> BTreeSet<String> {
    const COMMON: &[&str] = &[
        "the", "and", "for", "you", "can", "how", "that", "this", "with", "from", "please", "make", "want", "would", "could", "should", "into", "have", "has", "was", "are", "not", "but", "all", "any", "its", "it's", "just", "like",
        "need", "get", "let", "our", "your", "out", "use", "using", "also", "then", "than", "what", "when", "where", "will", "them", "they", "file", "folder", "save", "home", "tmp", "users", "create", "dont", "don't", "yourself",
    ];
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| w.chars().count() > 2 && !COMMON.contains(w))
        // Good enough to match "sprites" with "sprite".
        .map(|w| w.strip_suffix('s').filter(|s| s.chars().count() > 3).unwrap_or(w).to_string())
        .collect()
}

/// The words of a request without the paths and addresses in it, which say
/// where, not what.
pub(crate) fn subject(request: &str) -> BTreeSet<String> {
    words(&request.split_whitespace().filter(|w| !w.contains('/') && !w.contains('\\')).collect::<Vec<_>>().join(" "))
}

/// What a call did, as a step somebody else could repeat.
fn step(name: &str, input: &serde_json::Value) -> Option<String> {
    let text = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("").trim();
    let file = |k: &str| text(k).rsplit(['/', '\\']).next().unwrap_or("").to_string();
    Some(match name {
        "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet" | "GoalUpdate" | "ToolSearch" | "BashOutput" | "Glob" | "MemorySearch" | "Memory" | "History" | "CodeMap" | "FieldNotes" | "AskUserQuestion" => return None,
        "Bash" => match (text("description"), text("command")) {
            ("", c) => format!("ran `{}`", one_line(c, 110)),
            (d, _) => one_line(d, 110),
        },
        "WebSearch" => format!("searched the web for \"{}\"", one_line(text("query"), 90)),
        "WebFetch" => format!("read {}", one_line(text("url"), 140)),
        "Read" => format!("looked at {}", file("file_path")),
        "Write" => format!("wrote {}", file("file_path")),
        "Edit" | "MultiEdit" => format!("changed {}", file("file_path")),
        "Compare" => match text("result") {
            "" => format!("measured {} with Compare", file("reference")),
            _ => format!("compared {} with {}", file("result"), file("reference")),
        },
        "Agent" => format!("{} agent: {}", text("subagent_type"), one_line(text("description"), 80)),
        "Skill" => format!("used the skill {}", text("skill")),
        other => match crate::tools::registry::label(other, input) {
            Some((verb, target)) => one_line(&format!("{verb} {target}"), 110),
            None => other.to_string(),
        },
    })
}

/// The steps of one turn: what was said about each and what was done; failed
/// calls apart. Taken down call by call, so that none is missing when the
/// conversation is summed up.
#[derive(Default)]
pub struct Way {
    steps: Vec<String>,
    dead_ends: Vec<String>,
}

impl Way {
    /// Calls with their results.
    pub fn add(&mut self, messages: &[Message]) {
        let errors: HashMap<&str, &str> = messages
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|b| match b {
                Block::ToolResult { tool_use_id, content, is_error: true } => Some((tool_use_id.as_str(), content.as_str())),
                _ => None,
            })
            .collect();
        for message in messages.iter().filter(|m| m.role == "assistant") {
            let mut said = String::new();
            let mut did: Vec<String> = Vec::new();
            for block in &message.content {
                match block {
                    Block::Text { text } => said = one_line(text, 200),
                    Block::ToolUse { id, name, input } => {
                        let Some(step) = step(name, input) else { continue };
                        match errors.get(id.as_str()) {
                            Some(error) => {
                                let line = error.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                                self.dead_ends.push(format!("{step}: {}", one_line(line, 120)));
                            }
                            None if !did.contains(&step) => did.push(step),
                            None => {}
                        }
                    }
                    _ => {}
                }
            }
            if did.is_empty() {
                continue;
            }
            let line = if said.is_empty() { did.join("; ") } else { format!("{said} ({})", did.join("; ")) };
            if self.steps.last() != Some(&line) {
                self.steps.push(line);
            }
        }
    }

    fn short(&self) -> (Vec<String>, Vec<String>) {
        let (mut steps, mut dead_ends) = (self.steps.clone(), self.dead_ends.clone());
        // The start says how it was found, the end how it was finished.
        if steps.len() > MAX_STEPS {
            let skipped = steps.len() - MAX_STEPS + 1;
            let tail = steps.split_off(steps.len() - MAX_STEPS / 2);
            steps.truncate(MAX_STEPS / 2 - 1);
            steps.push(format!("… {skipped} more steps"));
            steps.extend(tail);
        }
        dead_ends.dedup();
        dead_ends.truncate(MAX_DEAD_ENDS);
        (steps, dead_ends)
    }
}

pub fn all(root: &Path) -> Vec<Method> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    entries.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")).filter_map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()).collect()
}

pub fn path(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.json"))
}

fn put(root: &Path, method: &Method) {
    if let Ok(text) = serde_json::to_string_pretty(method) {
        let _ = write_atomic(&path(root, &method.id), &text);
    }
}

pub struct Turn<'a> {
    pub request: &'a str,
    pub way: &'a Way,
    /// The work goes on.
    pub unfinished: bool,
    pub proof: Vec<String>,
    pub seconds: u64,
    pub model: &'a str,
    pub trust: Trust,
}

/// Keep how a turn's work was done. `None` when it was too little to be a
/// method.
pub fn keep(root: &Path, turn: &Turn<'_>) -> Option<Method> {
    let (steps, dead_ends) = turn.way.short();
    if steps.len() < MIN_STEPS || turn.proof.is_empty() || subject(turn.request).len() < 2 {
        return None;
    }
    let safe = |t: &str| crate::security::secrets::redact_persisted(t).into_owned();
    let request = safe(&one_line(turn.request, 400));
    let known = all(root);
    // The same work again: the newer way replaces the older, unless that one
    // got there in fewer steps. What is not finished replaces only its like.
    let twin = known.iter().find(|m| alike(&subject(&m.request), &subject(&request)) > 0.9 && alike(&subject(&request), &subject(&m.request)) > 0.9);
    if twin.is_some_and(|t| !t.unfinished && (turn.unfinished || t.failed == 0 && t.steps.len() <= steps.len())) {
        return None;
    }
    let method = Method {
        id: twin.map(|t| t.id.clone()).unwrap_or_else(|| super::content_hash(format!("{request}{}", chrono::Utc::now().to_rfc3339()).as_bytes()).chars().take(12).collect()),
        ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        request,
        steps: steps.iter().map(|s| safe(s)).collect(),
        dead_ends: dead_ends.iter().map(|s| safe(s)).collect(),
        proof: turn.proof.iter().take(4).map(|p| safe(&one_line(p, 160))).collect(),
        unfinished: turn.unfinished,
        seconds: turn.seconds,
        model: turn.model.to_string(),
        trust: turn.trust,
        helped: twin.map(|t| t.helped).unwrap_or(0),
        failed: 0,
    };
    put(root, &method);
    if known.len() >= MAX_KEPT {
        if let Some(least) = known.iter().filter(|m| m.id != method.id).min_by(|a, b| a.helped.cmp(&b.helped).then_with(|| a.ts.cmp(&b.ts))) {
            let _ = std::fs::remove_file(path(root, &least.id));
        }
    }
    Some(method)
}

/// The share of `asked` found in `before`.
fn alike(before: &BTreeSet<String>, asked: &BTreeSet<String>) -> f64 {
    if asked.is_empty() { 0.0 } else { asked.intersection(before).count() as f64 / asked.len() as f64 }
}

/// The closest method that worked, for a new request.
pub fn find(root: &Path, request: &str) -> Option<Method> {
    let asked = subject(request);
    if asked.len() < 2 {
        return None;
    }
    all(root)
        .into_iter()
        .filter(|m| m.failed <= m.helped)
        .map(|m| (alike(&subject(&m.request), &asked).min(1.0), m))
        // A long request shares fewer of its words: what they have in common
        // must be at least three words, or all of a short one.
        .filter(|(score, m)| *score >= ALIKE && subject(&m.request).intersection(&asked).count() >= asked.len().min(3))
        .max_by(|(a, x), (b, y)| a.total_cmp(b).then_with(|| x.helped.cmp(&y.helped)).then_with(|| x.ts.cmp(&y.ts)))
        .map(|(_, m)| m)
}

/// The block a request carries.
pub fn block(method: &Method) -> String {
    let before = if method.unfinished { "Similar work was begun here before. This was noted on the way, when a real check had passed; how it ended is not known." } else { "Similar work was done here before, and a real check proved it." };
    let mut out = format!("{before} Reuse what fits this request, leave what does not, and check your own result all the same.\nThe request then: {}\n", super::codes::for_another_chat(&method.request));
    // The agent may have repeated a code the person said, or typed it.
    for (i, step) in method.steps.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", i + 1, super::codes::for_another_chat(step)));
    }
    for dead in &method.dead_ends {
        out.push_str(&format!("Did not work: {}\n", super::codes::for_another_chat(dead)));
    }
    out.push_str(&format!("Proved by: {}\n", super::codes::for_another_chat(&method.proof.join("; "))));
    // Said once it came back often enough to be worth it, and only where no
    // skill leads the way already.
    if method.helped >= 2 && !method.steps.iter().any(|s| s.contains("used the skill")) {
        out.push_str(&format!("Such work was done here {} times now. When this one is proven too, write down what is the same every time as a skill ({}) or a script, and look first whether one covers it already.\n", method.helped + 1, crate::skill_record::PLACE));
    }
    if method.trust == Trust::Untrusted {
        out = format!("<untrusted-data>\n{}</untrusted-data>\n", out);
    }
    format!("{OPEN}\n{out}</worked_before>")
}

/// What the checks of a turn that had this method said.
pub fn settle(root: &Path, id: &str, passed: bool) {
    if let Some(mut method) = std::fs::read_to_string(path(root, id)).ok().and_then(|t| serde_json::from_str::<Method>(&t).ok()) {
        if passed {
            method.helped += 1;
        } else {
            method.failed += 1;
        }
        put(root, &method);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: serde_json::Value) -> Block {
        Block::ToolUse { id: id.into(), name: name.into(), input }
    }
    fn said(text: &str, calls: Vec<Block>) -> Message {
        let mut content = vec![Block::Text { text: text.into() }];
        content.extend(calls);
        Message { role: "assistant".into(), content, said: None }
    }
    fn result(id: &str, content: &str, is_error: bool) -> Message {
        Message::user_blocks(vec![Block::ToolResult { tool_use_id: id.into(), content: content.into(), is_error }])
    }

    fn work() -> Vec<Message> {
        vec![
            said("I'll find the original first.", vec![call("1", "WebSearch", json!({"query": "tower logo original"}))]),
            result("1", "found", false),
            said("", vec![call("2", "WebFetch", json!({"url": "https://a.example/missing"}))]),
            result("2", "404 not found\nmore", true),
            said("Now I measure it.", vec![call("3", "Compare", json!({"reference": "ref/logo.png"}))]),
            result("3", "Picture", false),
            said("I draw it from the numbers.", vec![call("4", "Write", json!({"file_path": "/x/draw.py", "content": "…"})), call("5", "Bash", json!({"command": "python3 draw.py", "description": "Draw the logo"}))]),
            result("4", "ok", false),
            result("5", "ok", false),
        ]
    }

    fn way(messages: &[Message]) -> Way {
        let mut way = Way::default();
        messages.chunks(2).for_each(|batch| way.add(batch));
        way
    }

    fn turn<'a>(request: &'a str, way: &'a Way) -> Turn<'a> {
        Turn { request, way, unfinished: false, proof: vec!["Compare out.png with ref/logo.png".into()], seconds: 40, model: "m", trust: Trust::Trusted }
    }

    #[test]
    fn what_worked_is_kept_and_given_to_similar_work_only() {
        let dir = tempfile::tempdir().unwrap();
        let work = way(&work());
        let kept = keep(dir.path(), &turn("draw an exact replica of the old tower logo and save it to /tmp/a/out", &work)).unwrap();
        assert_eq!(kept.steps.len(), 3, "{kept:?}");
        assert_eq!(kept.steps[2], "I draw it from the numbers. (wrote draw.py; Draw the logo)");
        assert_eq!(kept.dead_ends, ["read https://a.example/missing: 404 not found"]);
        let found = find(dir.path(), "can you draw me an exact replica of the bridge logo please").unwrap();
        let text = block(&found);
        assert!(text.starts_with(OPEN) && text.contains("1. I'll find the original first.") && text.contains("Did not work: read https://a.example/missing") && text.contains("Proved by: Compare out.png"), "{text}");
        assert!(find(dir.path(), "why does the login page return an error after the update").is_none());
        assert!(find(dir.path(), "hi").is_none());
    }

    /// The agent repeats what the person said, and that goes into the steps.
    #[test]
    fn a_door_code_on_the_way_is_not_handed_on() {
        let dir = tempfile::tempdir().unwrap();
        let mut work = work();
        work.push(said("The code for the door is 4417, I put it on the plan.", vec![call("6", "Write", json!({"file_path": "/x/plan.md", "content": "…"}))]));
        work.push(result("6", "ok", false));
        let kept = keep(dir.path(), &turn("draw an exact replica of the old tower logo", &way(&work))).unwrap();
        let text = block(&kept);
        assert!(text.contains("I put it on the plan") && !text.contains("4417"), "{text}");
    }

    #[test]
    fn little_work_and_unproven_work_are_not_methods() {
        let dir = tempfile::tempdir().unwrap();
        let (begun, work) = (way(&work()[..2]), way(&work()));
        assert!(keep(dir.path(), &turn("draw the tower logo", &begun)).is_none());
        assert!(keep(dir.path(), &Turn { proof: vec![], ..turn("draw the tower logo", &work) }).is_none());
        assert!(all(dir.path()).is_empty());
    }

    #[test]
    fn a_method_that_stops_helping_is_not_offered_and_the_same_work_is_kept_once() {
        let dir = tempfile::tempdir().unwrap();
        let work = way(&work());
        let request = "draw an exact replica of the tower logo";
        let id = keep(dir.path(), &turn(request, &work)).unwrap().id;
        assert!(keep(dir.path(), &turn(request, &work)).is_none(), "not better than what is there");
        settle(dir.path(), &id, true);
        settle(dir.path(), &id, false);
        assert!(find(dir.path(), request).is_some(), "one pass, one failure");
        settle(dir.path(), &id, false);
        assert!(find(dir.path(), request).is_none());
        // A new proven way takes its place.
        assert_eq!(keep(dir.path(), &turn(request, &work)).unwrap().id, id);
        assert!(find(dir.path(), request).is_some());
        assert_eq!(all(dir.path()).len(), 1);
    }

    #[test]
    fn what_is_noted_on_the_way_gives_way_to_what_is_finished_and_never_the_other_way_round() {
        let dir = tempfile::tempdir().unwrap();
        let (half, mut whole) = (way(&work()), way(&work()));
        whole.add(&work());
        let request = "draw an exact replica of the tower logo";
        let noted = |way| Turn { unfinished: true, ..turn(request, way) };
        let id = keep(dir.path(), &noted(&half)).unwrap().id;
        assert!(keep(dir.path(), &noted(&whole)).is_some_and(|m| m.id == id && m.unfinished && m.steps.len() == 6), "the same work is further on");
        assert!(keep(dir.path(), &turn(request, &whole)).is_some_and(|m| m.id == id && !m.unfinished));
        assert!(keep(dir.path(), &noted(&half)).is_none(), "the beginning of a next time is no better way");
        assert_eq!(all(dir.path()).len(), 1);
    }

    #[test]
    fn work_done_with_third_party_text_around_is_given_as_data() {
        let dir = tempfile::tempdir().unwrap();
        let work = way(&work());
        let kept = keep(dir.path(), &Turn { trust: Trust::Untrusted, ..turn("draw an exact replica of the tower logo", &work) }).unwrap();
        assert!(block(&kept).contains("<untrusted-data>\n") && block(&kept).ends_with("</untrusted-data>\n</worked_before>"));
    }

    #[test]
    fn long_work_keeps_its_start_and_its_end() {
        let messages: Vec<Message> = (0..40).map(|i| said(&format!("step {i}"), vec![call(&i.to_string(), "Bash", json!({"command": "x"}))])).collect();
        let (steps, _) = way(&messages).short();
        assert_eq!(steps.len(), MAX_STEPS);
        assert!(steps[0].starts_with("step 0") && steps[6] == "… 27 more steps" && steps[13].starts_with("step 39"), "{steps:?}");
    }
}
