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
    pub lines: Vec<(usize, String)>,
}

/// A slip of the hand in one of these says nothing about the way.
fn is_a_way(tool: &str) -> bool {
    !matches!(
        tool,
        "Read" | "Write" | "Edit" | "MultiEdit" | "SymbolEdit" | "NotebookEdit" | "Grep" | "Glob" | "LS" | "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskGet" | "TaskList" | "GoalUpdate" | "Talk" | "ToolSearch" | "History" | "ContextStatus" | "Handoff" | "AskUserQuestion" | "AgentWait" | "Tell" | "BashOutput"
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
    split_under(summary, &[NAMED_UNDER])
}

/// A summary without its sections whose headings begin like one of `under`,
/// and the lines of those.
pub fn split_under(summary: &str, under: &[&str]) -> (String, Vec<String>) {
    let (mut rest, mut named, mut inside, mut found) = (Vec::new(), Vec::<String>::new(), false, false);
    for line in summary.lines() {
        if let Some(words) = heading(line) {
            inside = under.iter().any(|name| words.starts_with(name));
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

/// A line without its count of others like it, and that count.
fn bare(line: &str) -> &str {
    line.rsplit_once(MORE_ALIKE).map_or(line, |(bare, _)| bare)
}

fn more_of(line: &str) -> usize {
    line.rsplit_once(MORE_ALIKE).and_then(|(_, n)| n.split(' ').next()?.parse().ok()).unwrap_or(0)
}

/// What a call that failed has in common with others: its line without the
/// numbers in it. `None` for what somebody put in words.
fn kind_of(line: &str) -> Option<String> {
    let line = line.starts_with('`').then_some(line)?;
    let line = bare(line);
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
    /// All that failed: what is `kept` on disk or in an earlier summary, and
    /// what the calls after that add and take away. Without a summary the
    /// conversation is a new one, and what was kept is not its own.
    pub fn gather(messages: &[Message], kept: &[(usize, String)]) -> Self {
        let mut tried = Tried::default();
        if let Some(summary) = messages.iter().find(|m| is_summary(m)) {
            tried.lines = kept.to_vec();
            for line in carried(&summary.text(), HEADING) {
                let numbered = line.strip_prefix('W').and_then(|l| l.split_once(' ')).and_then(|(n, what)| Some((n.parse().ok()?, what.to_string())));
                if let Some(numbered) = numbered.filter(|(n, _)| tried.lines.iter().all(|(known, _)| known != n)) {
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
                    let mark = if brief.contains("[clipped]") { format!(" #{:04x}", crate::again::hash(crate::expect::without(name, input).to_string()) & 0xffff) } else { String::new() };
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
        self.lines.iter().map(|(n, _)| *n).max().unwrap_or(0) + 1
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
            let numbers = |words: &HashSet<String>| words.iter().filter(|w| w.contains(|c: char| c.is_ascii_digit())).cloned().collect::<HashSet<_>>();
            // "None", and what is kept already in nearly the same words.
            if new.len() < 3 || self.lines.iter().any(|(_, kept)| { let kept = words(kept); new.intersection(&kept).count() * 5 >= new.len() * 4 && numbers(&new).is_subset(&kept) }) {
                continue;
            }
            // A backtick in front is the mark of a call Meccha saw.
            let line = if line.starts_with('`') { format!("tried {line}") } else { line.clone() };
            self.lines.push((self.next(), one_line(&line)));
        }
    }

    /// Many calls that differ only in a number, and failed for the same
    /// reason, are one way that failed: the newest stands for them all.
    pub fn merge_alike(&mut self) {
        let mut many: HashMap<String, usize> = HashMap::new();
        for (_, line) in &self.lines {
            if let Some(kind) = kind_of(line) {
                *many.entry(kind).or_default() += 1 + more_of(line);
            }
        }
        let mut newest: HashMap<String, usize> = HashMap::new();
        let mut out: Vec<Option<(usize, String)>> = Vec::new();
        for (number, line) in std::mem::take(&mut self.lines) {
            let kind = kind_of(&line).filter(|kind| many[kind] > 3);
            let at = out.len();
            let before = kind.and_then(|kind| newest.insert(kind, at)).and_then(|at| out[at].take());
            out.push(Some(match before {
                Some((first, old)) => (first, format!("{}{MORE_ALIKE}{} more", bare(&line), more_of(&old) + more_of(&line) + 1)),
                None => (number, line),
            }));
        }
        self.lines = out.into_iter().flatten().collect();
    }

    /// The numbers of those in view when `room` characters hold them: what
    /// somebody put in words says more than a call, so it comes first; of
    /// each, what bears on `work` and the newest.
    pub fn in_view(&self, work: &str, room: usize) -> HashSet<usize> {
        let mut left = room;
        let mut out = HashSet::new();
        for calls in [false, true] {
            let these: Vec<&(usize, String)> = self.lines.iter().filter(|(_, line)| line.starts_with('`') == calls).collect();
            let texts: Vec<&str> = these.iter().map(|(_, line)| line.as_str()).collect();
            for ((number, line), shown) in these.iter().zip(crate::in_view::choose(&texts, work, left)) {
                if shown {
                    left = left.saturating_sub(line.chars().count() + 8);
                    out.insert(*number);
                }
            }
        }
        out
    }

    /// Those `shown` as they go into the summary, and a line on the others;
    /// `None` when nothing failed.
    pub fn section(&self, shown: &HashSet<usize>) -> Option<String> {
        if self.lines.is_empty() {
            return None;
        }
        let hidden: Vec<&str> = self.lines.iter().filter(|(n, _)| !shown.contains(n)).map(|(_, line)| line.as_str()).collect();
        let mut out = format!("{HEADING}\n");
        out.extend(crate::in_view::more("way that failed", "ways that failed", &hidden).map(|more| format!("- {more}\n")));
        out.extend(self.lines.iter().filter(|(n, _)| shown.contains(n)).map(|(number, line)| format!("- W{number} {line}\n")));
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
    fn compact(kept: &mut Vec<(usize, String)>, before: Option<&Message>, done: Vec<Message>, summary: &str, room: usize) -> Message {
        let prefix: Vec<Message> = before.cloned().into_iter().chain(done).collect();
        let mut tried = Tried::gather(&prefix, kept);
        let (body, named) = split(summary);
        tried.take(&named);
        tried.merge_alike();
        *kept = tried.lines.clone();
        let mut message = crate::compaction::summary_message(1, &["Do it".into()], &[], &body);
        if let Some(Block::Text { text }) = message.content.first_mut() {
            text.push_str(&format!("\n\n{}\n\n<rehydrated_context>\n- not one of them\n</rehydrated_context>", tried.section(&tried.in_view("", room)).unwrap_or_default()));
        }
        message
    }

    #[test]
    fn what_failed_stays_word_for_word_through_many_compactions() {
        let mut kept = Vec::new();
        let first = compact(
            &mut kept,
            None,
            [call("t1", "make fast", Some("cc: error: no such option -O9")), call("t2", "make slow", None)].concat(),
            "### Goal\nFaster.\n\n### Tried and failed\n- tried caching the parser's table; failed because the grammar changes at run time, shown by parser.rs:88\n- None\n\n### Next steps\n- Try the pool.",
            10_000,
        );
        assert!(first.text().contains("### Next steps\n- Try the pool.") && !first.text().contains("### Tried and failed"), "{}", first.text());
        let mut message = first;
        for i in 0..25 {
            message = compact(&mut kept, Some(&message), call(&format!("u{i}"), &format!("ls {i}"), None), "Goal: faster. Nothing new.", 10_000);
        }
        let text = message.text();
        assert_eq!(text.matches("tried caching the parser's table; failed because the grammar changes at run time, shown by parser.rs:88").count(), 1, "{text}");
        assert!(text.contains("- W1 `Bash(command=\"make fast\")` failed: cc: error: no such option -O9 · call:t1"), "{text}");
        assert_eq!(text.matches("not one of them").count(), 1);
        // Said again in other words, it is still one.
        message = compact(&mut kept, Some(&message), Vec::new(), "Goal: faster.\n\n**Tried and failed:**\n1. Tried caching the table of the parser; failed because the grammar changes at run time", 10_000);
        assert_eq!(message.text().matches("grammar changes").count(), 1);
        // One was seen to work, the other is said to.
        message = compact(&mut kept, Some(&message), call("t3", "make fast", None), "Done.\n## Tried and failed\n- works after all: W2", 10_000);
        assert!(!message.text().contains(HEADING), "{}", message.text());
    }

    #[test]
    fn what_is_out_of_view_is_kept_and_counted() {
        let mut kept = Vec::new();
        let mut message = compact(&mut kept, None, Vec::new(), "x", 1);
        for i in 0..30 {
            let named = format!("Work.\n## Tried and failed\n- way number{i} with colour{i} and size{i} broke at step{i}");
            let command = format!("run {}{}", char::from(b'a' + (i % 26) as u8), if i < 26 { "" } else { "a" });
            message = compact(&mut kept, Some(&message), call(&format!("t{i}"), &command, Some("error: no")), &named, 900);
        }
        let text = message.text();
        // What was put in words comes first, and nothing is thrown away.
        assert!(text.contains("way number29") && text.contains("way number20") && !text.contains("way number0 "), "{text}");
        let hidden: usize = text.split("- … ").nth(1).and_then(|t| t.split(' ').next()).unwrap().parse().unwrap();
        assert_eq!((hidden + text.matches("\n- W").count(), kept.len()), (60, 60), "{text}");
        assert!(text.contains(" more ways that failed in the mission's file: "), "{text}");
        // What the work turns to again is in view again.
        let tried = Tried { lines: kept };
        assert!(tried.in_view("next: colour0 and size0", 900).contains(&2), "{tried:?}");
    }

    #[test]
    fn calls_that_failed_alike_become_one_line() {
        let mut kept = Vec::new();
        let mut message = compact(&mut kept, None, call("first", "make book", Some("error: no such font")), "x", 700);
        for i in 0..60 {
            message = compact(&mut kept, Some(&message), call(&format!("t{i}"), &format!("python import_{i}.py --box {}", i * 13), Some("error: no box")), "Work.", 700);
            assert!(i != 2 || kept.len() == 4, "a few stay as they are: {kept:?}");
        }
        let text = message.text();
        assert!(text.contains("- W1 `Bash(command=\"make book\")` failed: error: no such font · call:first"), "{text}");
        assert!(text.contains(&format!("import_59.py --box 767\")` failed: error: no box · call:t59{MORE_ALIKE}59 more")) && kept.len() == 2, "{text}");
        assert_eq!(kind_of("tried it 5 times"), None);
    }

    #[test]
    fn slips_and_calls_that_never_ran_are_no_ways() {
        let mut done = call("t1", "deploy", Some("Not run: the call before this one failed."));
        done.push(Message::assistant_blocks(vec![Block::ToolUse { id: "e".into(), name: "Edit".into(), input: json!({"file_path": "a"}) }]));
        done.push(Message::user_blocks(vec![Block::ToolResult { tool_use_id: "e".into(), content: "old_string was not found".into(), is_error: true }]));
        assert!(Tried::gather(&done, &[]).lines.is_empty());
        assert_eq!(split("Only text, no such section.\n# Goal\nx"), ("Only text, no such section.\n# Goal\nx".to_string(), Vec::new()));
    }
}
