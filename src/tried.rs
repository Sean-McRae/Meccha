//! What did not work, kept word for word for as long as the work goes on.
//!
//! A summary is written anew with every compaction, and what failed is the
//! first to fall out of it: it looks finished. After twenty of them an agent
//! goes down the same dead ends again. So the lines on what failed are no
//! part of the summary: the model names new ones once, Meccha adds the calls
//! it saw fail, and all of them go into every later summary as they are,
//! until one is said, or seen, to work after all.

use crate::compaction::{call_brief, carried, failure_line, is_summary};
use crate::provider::{Block, Message};
use std::collections::{HashMap, HashSet};

pub const HEADING: &str = "## Did not work (kept word for word through every compaction; try none of it again unless what stopped it has changed)";
/// The section of a summary a model names them in.
const NAMED_UNDER: &str = "tried and failed";
const AFTER_ALL: &str = "works after all";
const LINE: usize = 600;
const MORE_ALIKE: &str = " · failed alike, differing only in a number: ";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tried {
    /// `W<n> <what>`, oldest first. What Meccha saw fail itself begins with
    /// the call in backticks.
    lines: Vec<(usize, String)>,
    left_out: usize,
}

/// A slip of the hand in one of these says nothing about the way.
fn is_a_way(tool: &str) -> bool {
    !matches!(
        tool,
        "Read" | "Write" | "Edit" | "MultiEdit" | "SymbolEdit" | "NotebookEdit" | "Grep" | "Glob" | "LS" | "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskGet" | "TaskList" | "GoalUpdate" | "Talk" | "ToolSearch" | "History" | "ContextStatus" | "Handoff" | "AskUserQuestion" | "AgentWait" | "BashOutput"
    )
}

fn one_line(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= LINE {
        return flat;
    }
    format!("{}…", flat.chars().take(LINE - 1).collect::<String>())
}

fn words(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// The words of a heading, without its marks: `### **Tried and failed:**`.
fn heading(line: &str) -> Option<String> {
    let line = line.trim();
    let marked = line.starts_with('#') || line.starts_with("**") && line.trim_end_matches(':').ends_with("**");
    marked.then(|| line.trim_matches(|c: char| !c.is_alphabetic()).to_lowercase())
}

/// A summary without its section on what failed, and the lines of that.
pub fn split(summary: &str) -> (String, Vec<String>) {
    let (mut rest, mut named, mut inside, mut found) = (Vec::new(), Vec::<String>::new(), false, false);
    for line in summary.lines() {
        if let Some(words) = heading(line) {
            inside = words.starts_with(NAMED_UNDER);
            found |= inside;
            if inside {
                continue;
            }
        }
        if !inside {
            rest.push(line);
            continue;
        }
        let text = line.trim();
        let item = text.strip_prefix(['-', '*', '•']).or_else(|| text.split_once(['.', ')']).filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).map(|(_, rest)| rest));
        match (item, named.last_mut()) {
            (Some(item), _) => named.push(item.trim().to_string()),
            (None, Some(last)) if !text.is_empty() => last.push_str(&format!(" {text}")),
            (None, None) if !text.is_empty() => named.push(text.to_string()),
            _ => {}
        }
    }
    let rest = rest.join("\n").trim().to_string();
    if !found || rest.is_empty() {
        return (summary.trim().to_string(), named);
    }
    (rest, named)
}

/// What a call that failed has in common with others: its line without the
/// numbers in it. `None` for what somebody put in words.
fn kind_of(line: &str) -> Option<String> {
    let line = line.starts_with('`').then_some(line)?;
    let line = line.rsplit_once(MORE_ALIKE).map_or(line, |(bare, _)| bare);
    let line = line.rsplit_once(" · call:").map_or(line, |(bare, _)| bare);
    let mut out = String::new();
    for c in line.chars() {
        match c.is_ascii_digit() {
            true if out.ends_with('#') => {}
            true => out.push('#'),
            false => out.push(c),
        }
    }
    Some(out)
}

impl Tried {
    /// What earlier summaries in `messages` carry, and what the calls after
    /// them add and take away.
    pub fn in_messages(messages: &[Message]) -> Self {
        let mut tried = Tried::default();
        if let Some(summary) = messages.iter().find(|m| is_summary(m)) {
            for line in carried(&summary.text(), HEADING) {
                if let Some(rest) = line.strip_prefix("… ") {
                    tried.left_out = rest.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
                    continue;
                }
                let numbered = line.strip_prefix('W').and_then(|l| l.split_once(' ')).and_then(|(n, what)| Some((n.parse().ok()?, what.to_string())));
                if let Some(numbered) = numbered {
                    tried.lines.push(numbered);
                }
            }
        }
        let mut open: HashMap<&str, String> = HashMap::new();
        for block in messages.iter().filter(|m| !is_summary(m)).flat_map(|m| &m.content) {
            match block {
                Block::ToolUse { id, name, input } if is_a_way(name) => {
                    let brief = call_brief(name, input);
                    // Two long commands may begin alike.
                    let mark = if brief.contains("[clipped]") { format!(" #{:04x}", crate::again::hash(input.to_string()) & 0xffff) } else { String::new() };
                    open.insert(id.as_str(), format!("`{brief}`{mark}"));
                }
                Block::ToolResult { tool_use_id, content, is_error } => {
                    let Some(call) = open.remove(tool_use_id.as_str()) else { continue };
                    // It never began.
                    if content.starts_with("Not run") {
                        continue;
                    }
                    let known = tried.lines.iter().position(|(_, line)| line.starts_with(&call));
                    let number = known.map(|at| tried.lines.remove(at).0);
                    if *is_error {
                        let why = failure_line(content).map(|l| format!(": {l}")).unwrap_or_default();
                        let number = number.unwrap_or_else(|| tried.next());
                        tried.lines.push((number, one_line(&format!("{call} failed{why} · call:{tool_use_id}"))));
                    }
                }
                _ => {}
            }
        }
        tried
    }

    fn next(&self) -> usize {
        self.lines.iter().map(|(n, _)| *n).max().unwrap_or(0).max(self.left_out) + 1
    }

    /// What a model named: new ways that failed, and kept ones that work
    /// after all.
    pub fn take(&mut self, named: &[String]) {
        for line in named {
            let plain = line.trim_matches(['`', '*', ' ']);
            if plain.to_lowercase().starts_with(AFTER_ALL) {
                let lifted: HashSet<usize> = plain.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.strip_prefix(['W', 'w'])?.parse().ok()).collect();
                self.lines.retain(|(n, _)| !lifted.contains(n));
                continue;
            }
            let new = words(line);
            // "None", and what is kept already in nearly the same words.
            if new.len() < 3 || self.lines.iter().any(|(_, kept)| { let kept = words(kept); new.intersection(&kept).count() * 5 >= new.len() * 4 }) {
                continue;
            }
            // A backtick in front is the mark of a call Meccha saw.
            let line = if line.starts_with('`') { format!("tried {line}") } else { line.clone() };
            self.lines.push((self.next(), one_line(&line)));
        }
    }

    /// Keep what `budget` characters hold. Calls that failed alike become one
    /// line first. Then calls go, the oldest first: what somebody put in words
    /// says more.
    pub fn fit(&mut self, budget: usize) {
        let size = |lines: &[(usize, String)]| lines.iter().map(|(_, line)| line.chars().count() + 8).sum::<usize>();
        if size(&self.lines) > budget {
            self.merge_alike();
        }
        let mut used = size(&self.lines);
        for calls in [true, false] {
            while used > budget {
                let Some(at) = self.lines.iter().position(|(_, line)| !calls || line.starts_with('`')) else { break };
                used -= self.lines.remove(at).1.chars().count() + 8;
                self.left_out += 1;
            }
        }
    }

    /// The newest of the calls that differ only in a number, and failed for
    /// the same reason, stands for them all.
    fn merge_alike(&mut self) {
        let mut newest: HashMap<String, usize> = HashMap::new();
        let mut out: Vec<Option<(usize, String)>> = Vec::new();
        for (number, line) in std::mem::take(&mut self.lines) {
            let Some(kind) = kind_of(&line) else {
                out.push(Some((number, line)));
                continue;
            };
            let before = newest.insert(kind, out.len()).and_then(|at| out[at].take());
            let Some((first, old)) = before else {
                out.push(Some((number, line)));
                continue;
            };
            let count = |line: &str| line.rsplit_once(MORE_ALIKE).and_then(|(_, n)| n.split(' ').next()?.parse::<usize>().ok()).unwrap_or(0);
            let more = count(&old) + count(&line) + 1;
            let bare = line.rsplit_once(MORE_ALIKE).map_or(line.as_str(), |(bare, _)| bare);
            out.push(Some((first, format!("{bare}{MORE_ALIKE}{more} more"))));
        }
        self.lines = out.into_iter().flatten().collect();
    }

    /// As it goes into the summary; `None` when nothing failed.
    pub fn section(&self) -> Option<String> {
        if self.lines.is_empty() && self.left_out == 0 {
            return None;
        }
        let mut out = format!("{HEADING}\n");
        if self.left_out > 0 {
            out.push_str(&format!("- … {} more left out here; History(action=\"grep\", pattern=a word of it) finds them\n", self.left_out));
        }
        for (number, line) in &self.lines {
            out.push_str(&format!("- W{number} {line}\n"));
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, command: &str, failed: Option<&str>) -> Vec<Message> {
        vec![
            Message::assistant_blocks(vec![Block::ToolUse { id: id.into(), name: "Bash".into(), input: json!({"command": command}) }]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: id.into(), content: failed.unwrap_or("fine").into(), is_error: failed.is_some() }]),
        ]
    }

    /// One compaction: what the model wrote, and what was done before it.
    fn compact(before: Option<&Message>, done: Vec<Message>, summary: &str, budget: usize) -> Message {
        let prefix: Vec<Message> = before.cloned().into_iter().chain(done).collect();
        let mut tried = Tried::in_messages(&prefix);
        let (body, named) = split(summary);
        tried.take(&named);
        tried.fit(budget);
        let mut message = crate::compaction::summary_message(1, &["Do it".into()], &[], &body);
        if let Some(Block::Text { text }) = message.content.first_mut() {
            text.push_str(&format!("\n\n{}\n\n<rehydrated_context>\n- not one of them\n</rehydrated_context>", tried.section().unwrap_or_default()));
        }
        message
    }

    #[test]
    fn what_failed_stays_word_for_word_through_many_compactions() {
        let first = compact(
            None,
            [call("t1", "make fast", Some("cc: error: no such option -O9")), call("t2", "make slow", None)].concat(),
            "### Goal\nFaster.\n\n### Tried and failed\n- tried caching the parser's table; failed because the grammar changes at run time, shown by parser.rs:88\n- None\n\n### Next steps\n- Try the pool.",
            10_000,
        );
        assert!(first.text().contains("### Next steps\n- Try the pool.") && !first.text().contains("### Tried and failed"), "{}", first.text());
        let mut message = first;
        for i in 0..25 {
            message = compact(Some(&message), call(&format!("u{i}"), &format!("ls {i}"), None), "Goal: faster. Nothing new.", 10_000);
        }
        let text = message.text();
        assert_eq!(text.matches("tried caching the parser's table; failed because the grammar changes at run time, shown by parser.rs:88").count(), 1, "{text}");
        assert!(text.contains("- W1 `Bash(command=\"make fast\")` failed: cc: error: no such option -O9 · call:t1"), "{text}");
        assert_eq!(text.matches("not one of them").count(), 1);
        // Said again in other words, it is still one.
        message = compact(Some(&message), Vec::new(), "Goal: faster.\n\n**Tried and failed:**\n1. Tried caching the table of the parser; failed because the grammar changes at run time", 10_000);
        assert_eq!(message.text().matches("grammar changes").count(), 1);
        // One was seen to work, the other is said to.
        message = compact(Some(&message), call("t3", "make fast", None), "Done.\n## Tried and failed\n- works after all: W2", 10_000);
        assert!(!message.text().contains(HEADING), "{}", message.text());
    }

    #[test]
    fn what_no_longer_fits_is_counted() {
        let mut message = compact(None, Vec::new(), "x", 1);
        for i in 0..30 {
            let named = format!("Work.\n## Tried and failed\n- way number{i} with colour{i} and size{i} broke at step{i}");
            let command = format!("run {}{}", char::from(b'a' + (i % 26) as u8), if i < 26 { "" } else { "a" });
            message = compact(Some(&message), call(&format!("t{i}"), &command, Some("error: no")), &named, 900);
        }
        let text = message.text();
        // What was put in words stays the longest.
        assert!(text.contains("way number29") && text.contains("way number20") && !text.contains("way number0 "), "{text}");
        let left: usize = text.split("- … ").nth(1).and_then(|t| t.split(' ').next()).unwrap().parse().unwrap();
        assert_eq!(left + text.matches("\n- W").count(), 60, "{text}");
    }

    #[test]
    fn calls_that_failed_alike_make_room_as_one_line() {
        let mut message = compact(None, call("first", "make book", Some("error: no such font")), "x", 700);
        for i in 0..60 {
            message = compact(Some(&message), call(&format!("t{i}"), &format!("python import_{i}.py --box {}", i * 13), Some("error: no box")), "Work.", 700);
        }
        let text = message.text();
        assert!(text.contains("- W1 `Bash(command=\"make book\")` failed: error: no such font · call:first"), "{text}");
        assert!(text.contains("import_59.py --box 767\")` failed: error: no box · call:t59") && !text.contains("left out here"), "{text}");
        let alike: usize = text.split(MORE_ALIKE).skip(1).filter_map(|t| t.split(' ').next()?.parse::<usize>().ok()).sum();
        assert_eq!(alike + text.matches("import_").count(), 60, "{text}");
        // One that then works is lifted, and what is said in words is none of them.
        assert_eq!(kind_of("tried it 5 times"), None);
    }

    #[test]
    fn slips_and_calls_that_never_ran_are_no_ways() {
        let mut done = call("t1", "deploy", Some("Not run: the call before this one failed."));
        done.push(Message::assistant_blocks(vec![Block::ToolUse { id: "e".into(), name: "Edit".into(), input: json!({"file_path": "a"}) }]));
        done.push(Message::user_blocks(vec![Block::ToolResult { tool_use_id: "e".into(), content: "old_string was not found".into(), is_error: true }]));
        assert_eq!(Tried::in_messages(&done).section(), None);
        assert_eq!(split("Only text, no such section.\n# Goal\nx"), ("Only text, no such section.\n# Goal\nx".to_string(), Vec::new()));
    }
}
