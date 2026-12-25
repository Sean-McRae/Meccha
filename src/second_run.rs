//! Worked out twice, by two who do not know of each other.
//!
//! A number that was computed looks the same whether the rule behind it was
//! read rightly or not, and reading it over again finds nothing: the reader
//! has already decided what the rule means. Somebody who starts from the
//! sources alone may read it differently, and where two results differ, one
//! rule can be read two ways or one of them slipped. So an answer that took
//! work and rests on computed numbers is worked out once more by a helper
//! that never sees it. The person has the answer meanwhile. Only the maker
//! decides, from the source, which of two numbers is right.

use crate::provider::{Block, Message};
use std::collections::BTreeSet;
use std::time::Duration;

/// Work shorter than this is not done twice.
const WORTH_IT: Duration = Duration::from_secs(90);

fn is_run(name: &str) -> bool {
    matches!(name, "Bash" | "BashOutput" | "Repl" | "Script" | "Terminal")
}

/// The numbers in a text that are hardly there by chance: three digits or
/// more, without separators.
fn numbers(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for word in text.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')) {
        let plain: String = word.trim_matches(['.', ',']).chars().filter(|c| *c != ',').collect();
        if plain.chars().filter(char::is_ascii_digit).count() >= 3 {
            out.insert(plain);
        }
    }
    out
}

/// The task for the second run, when the answer is one that deserves it.
/// `existing` tells whether a file was there before this turn.
pub fn task(request: &str, turn: &[Message], answer: &str, spent: Duration, existing: impl Fn(&str) -> bool) -> Option<String> {
    if spent < WORTH_IT {
        return None;
    }
    let calls: Vec<(&str, &str, &serde_json::Value)> = turn.iter().flat_map(|m| &m.content).filter_map(|b| match b {
        Block::ToolUse { id, name, input } => Some((id.as_str(), name.as_str(), input)),
        _ => None,
    }).collect();
    // Somebody else looked already.
    if calls.iter().any(|(_, name, _)| *name == "Agent") {
        return None;
    }
    let mut made = BTreeSet::new();
    for (_, name, input) in &calls {
        if matches!(*name, "Write" | "Edit" | "MultiEdit" | "SymbolEdit") {
            let path = input["file_path"].as_str()?;
            // Work on the person's own files is a change, not an answer.
            if existing(path) {
                return None;
            }
            made.insert(path.to_string());
        }
    }
    let runs: BTreeSet<&str> = calls.iter().filter(|(_, name, _)| is_run(name)).map(|(id, _, _)| *id).collect();
    let computed: String = turn.iter().flat_map(|m| &m.content).filter_map(|b| match b {
        Block::ToolResult { tool_use_id, content, is_error: false } if runs.contains(tool_use_id.as_str()) => Some(content.as_str()),
        _ => None,
    }).collect::<Vec<_>>().join("\n");
    let (said, seen) = (numbers(answer), numbers(&computed));
    if said.intersection(&seen).next().is_none() {
        return None;
    }
    let leave = if made.is_empty() {
        String::new()
    } else {
        format!("\nThese files are somebody else's try at it. Do not open or run them, so that yours is independent: {}\n", made.into_iter().collect::<Vec<_>>().join(", "))
    };
    Some(format!(
        "A person asked:\n\n{request}\n\nWork the answer out yourself, from the sources only, and change none of the person's files. Read every rule in the sources word by word before computing; where the words can be read two ways, take the reading closest to the words as they stand and in their order, and name the other one.{leave}\nReport briefly: every number or name asked for, each with the rule as you applied it in one line, then the places that can be read two ways with the number each reading gives. Do not go looking for further checks: one careful run is enough."
    ))
}

/// What the maker is told when the second run is done.
pub fn message(report: &str) -> String {
    format!(
        "{}\nThe person has your answer. Somebody who did not see it worked the same request out from the sources alone and got:\n\n{}\n\nCompare number by number. Where all agree, reply with only OK. Where one differs, either of you may be wrong: open the source at the rule in question, read its words again as they stand, and decide by them, not by who said it. If your answer changes, give the full answer again; if it does not, reply with only OK.\n</report_after_answer>",
        crate::agent::REPORT_OPEN,
        report.trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn turn(calls: &[(&str, serde_json::Value, &str)]) -> Vec<Message> {
        calls.iter().enumerate().flat_map(|(i, (name, input, result))| {
            [
                Message::assistant_blocks(vec![Block::ToolUse { id: i.to_string(), name: name.to_string(), input: input.clone() }]),
                Message::user_blocks(vec![Block::ToolResult { tool_use_id: i.to_string(), content: result.to_string(), is_error: false }]),
            ]
        }).collect()
    }

    #[test]
    fn only_computed_answers_that_took_work_are_worked_out_twice() {
        let long = Duration::from_secs(300);
        let sums = turn(&[("Write", json!({"file_path": "/w/sum.py"}), "ok"), ("Bash", json!({"command": "python3 sum.py"}), "total 22707.37")]);
        let new = |_: &str| false;
        let task = task("How much in May?", &sums, "We took £22,707.37 in May.", long, new).unwrap();
        assert!(task.contains("How much in May?") && task.contains("/w/sum.py"));
        assert!(!task.contains("22,707") && !task.contains("22707"), "it must not see the answer");
        let due = |t: &[Message], a: &str, d, e: bool| super::task("q", t, a, d, |_| e).is_some();
        assert!(!due(&sums, "We took £22,707.37.", Duration::from_secs(20), false), "quick work stays quick");
        assert!(!due(&sums, "It works now.", long, false), "no number was computed");
        assert!(!due(&sums, "All 22707.37 fixed.", long, true), "a change to the person's files");
        let helped = turn(&[("Bash", json!({"command": "x"}), "total 22707.37"), ("Agent", json!({"prompt": "check"}), "fine")]);
        assert!(!due(&helped, "£22,707.37", long, false));
    }
}
