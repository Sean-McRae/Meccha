//! What an answer says that nothing here has shown.
//!
//! A model that did not work something out can still write it down, and a
//! figure from nowhere reads like one that was measured. Whoever knows the
//! field would ask where it comes from; somebody who does not know it cannot
//! tell. So the figures and addresses of an answer are looked for in all that
//! was asked, read, found and run. What is in none of it is said to the model
//! once, and to the person if it stays. That is a fact, no verdict: it may
//! still be right.
//!
//! Only after work with tools: talk is not held up. Numbers under three
//! digits are everywhere by chance and are left alone.

use crate::provider::{Block, Message};
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// More than this says no more.
const NAMED: usize = 12;

fn regex(cell: &'static OnceLock<regex::Regex>, pattern: &str) -> &'static regex::Regex {
    cell.get_or_init(|| regex::Regex::new(pattern).unwrap())
}

fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// The ways a number may be written elsewhere: without separators, and
/// without the noughts after the point (15.00 is 15). Three digits after it
/// are thousands: 10,000 is not 10.
fn forms(number: &str) -> [String; 2] {
    let fraction = number.rfind(['.', ',']).is_some_and(|at| number.len() - at != 4);
    let trimmed = if fraction { number.trim_end_matches('0').trim_end_matches(['.', ',']) } else { number };
    [digits(number), digits(trimmed)]
}

fn value(number: &str) -> Option<f64> {
    number.replace(',', "").parse().ok()
}

/// All that was put before the model: requests, results and its own calls,
/// never what it said.
struct Seen {
    forms: BTreeSet<String>,
    values: Vec<f64>,
    /// Without the calls: writing an address down does not make it real.
    shown: String,
}

fn seen(messages: &[Message]) -> Option<Seen> {
    static NUMBER: OnceLock<regex::Regex> = OnceLock::new();
    let mut out = Seen { forms: BTreeSet::new(), values: Vec::new(), shown: String::new() };
    let mut texts: Vec<String> = Vec::new();
    for message in messages {
        for block in &message.content {
            match block {
                Block::Text { text } if message.role == "user" => {
                    // What was summed up or cleared away was seen and cannot
                    // be looked through any more.
                    if text.starts_with(crate::compaction::SUMMARY_OPEN) {
                        return None;
                    }
                    if !text.starts_with(crate::witness::OPEN) {
                        out.shown.push_str(text);
                        out.shown.push('\n');
                    }
                }
                Block::ToolResult { content, .. } => {
                    if content.starts_with(crate::compaction::MASKED_PREFIX) {
                        return None;
                    }
                    out.shown.push_str(content);
                    out.shown.push('\n');
                }
                Block::ToolUse { input, .. } => texts.push(input.to_string()),
                // Figures are read off pictures too.
                Block::Image { .. } => return None,
                _ => {}
            }
        }
    }
    for text in texts.iter().chain([&out.shown]) {
        for number in regex(&NUMBER, r"\d[\d.,]*(?:[ \u{a0}\u{202f}'’]\d{3}\b)*").find_iter(text) {
            let number = number.as_str().trim_end_matches(['.', ',']);
            out.forms.extend(forms(number));
            for part in number.split(|c: char| !c.is_ascii_digit()) {
                out.forms.insert(part.to_string());
            }
            out.values.extend(number.split([' ', '\u{a0}', '\u{202f}', '\'', '’']).filter_map(value));
        }
    }
    Some(out)
}

impl Seen {
    /// Seen as it stands, or as the longer number it is rounded from.
    fn has(&self, number: &str) -> bool {
        if forms(number).iter().any(|f| self.forms.contains(f)) {
            return true;
        }
        let Some(v) = value(number) else { return false };
        let all = digits(number);
        let whole = !number.contains('.');
        let exact = all.trim_start_matches('0').trim_end_matches(|c| whole && c == '0').len();
        let last = match number.split_once('.') {
            Some((_, after)) => 0.1f64.powi(after.len() as i32),
            None => 10f64.powi((all.len() - all.trim_end_matches('0').len()) as i32),
        };
        // One digit and noughts is what a guess looks like, and anything
        // would round to it; a percentage or thousands need three.
        let scales: &[f64] = match exact {
            0 | 1 => &[],
            2 => &[1.0],
            _ => &[1.0, 100.0, 0.01, 1e3, 1e-3, 1e-6],
        };
        scales.iter().any(|k| self.values.iter().any(|s| (s * k - v).abs() <= last * 0.5 + 1e-9))
    }
}

/// The prose of an answer: no code, no addresses.
fn prose(answer: &str) -> String {
    static CODE: OnceLock<regex::Regex> = OnceLock::new();
    regex(&CODE, r"(?s)```.*?(?:```|\z)|`[^`\n]*`|https?://\S+").replace_all(answer, " ").into_owned()
}

/// The figures an answer states: not those inside a name, a path or a code.
fn figures(answer: &str) -> Vec<String> {
    static FIGURE: OnceLock<regex::Regex> = OnceLock::new();
    let text = prose(answer);
    let mut out: Vec<String> = Vec::new();
    for found in regex(&FIGURE, r"\d{1,3}(?:[ \u{a0}\u{202f}'’]\d{3}\b)+(?:[.,]\d+)?|\d[\d.,]*").find_iter(&text) {
        let before = text[..found.start()].trim_end_matches(['-', '_', '.', '/', ':', '#', '+', '\\']);
        let after = &text[found.end()..];
        let in_name = before.ends_with(|c: char| c.is_alphanumeric())
            || text[..found.start()].ends_with(['#', '_', '\\', '/'])
            || after.starts_with(['_', '/', '\\'])
            || (after.starts_with(char::is_alphabetic) && after.split(|c: char| !c.is_alphanumeric()).next().is_some_and(|w| w.contains(|c: char| c.is_ascii_digit())));
        let figure = found.as_str().trim_end_matches(['.', ',']);
        if !in_name && digits(figure).trim_start_matches('0').len() >= 3 && !out.iter().any(|f| f == figure) {
            out.push(figure.to_string());
        }
    }
    out
}

fn addresses(answer: &str) -> Vec<String> {
    static ADDRESS: OnceLock<regex::Regex> = OnceLock::new();
    let mut out: Vec<String> = Vec::new();
    for found in regex(&ADDRESS, r#"https?://[^\s<>"'`)\]}|]+"#).find_iter(answer) {
        let address = found.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_', '/', '…']);
        let host = address.split("//").nth(1).unwrap_or("").split(['/', ':']).next().unwrap_or("");
        let here = !host.contains('.') || host.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        if !here && !out.iter().any(|a| a == address) {
            out.push(address.to_string());
        }
    }
    out
}

/// What the answer states that is in nothing asked, read, found or run.
/// Empty where no tool was used since `from`.
pub fn in_answer(messages: &[Message], from: usize, answer: &str) -> Vec<String> {
    let worked = messages[from.min(messages.len())..].iter().flat_map(|m| &m.content).any(|b| matches!(b, Block::ToolResult { .. }));
    let (figures, addresses) = (figures(answer), addresses(answer));
    if !worked || (figures.is_empty() && addresses.is_empty()) {
        return Vec::new();
    }
    let Some(seen) = seen(messages) else { return Vec::new() };
    let missing = |figure: &String| {
        if seen.has(figure) {
            return false;
        }
        // "2026 120" may be two numbers side by side.
        let parts: Vec<&str> = figure.split([' ', '\u{a0}', '\u{202f}', '\'', '’']).filter(|p| digits(p).trim_start_matches('0').len() >= 3).collect();
        !figure.contains([' ', '\u{a0}', '\u{202f}', '\'', '’']) || parts.is_empty() || !parts.iter().all(|p| seen.has(p))
    };
    let mut out: Vec<String> = figures.into_iter().filter(missing).collect();
    out.extend(addresses.into_iter().filter(|a| !seen.shown.contains(a.split("//").nth(1).unwrap_or(a).trim_start_matches("www."))));
    out.truncate(NAMED);
    out
}

/// As the model is told.
pub fn fact(what: &[String]) -> String {
    format!("The answer states what is in nothing that was asked, read, found or run here, so it was remembered, worked out in the head, or never worked out at all: {}.", what.join(", "))
}

/// As the person is told, when it stays.
pub fn note(what: &[String]) -> String {
    format!("Not found in anything that was read or run for this answer: {}.", what.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn after(result: &str) -> Vec<Message> {
        vec![
            Message::user_text("How many trips in April, and what did we take? The limit is 15.00.".to_string()),
            Message::assistant_blocks(vec![Block::ToolUse { id: "1".into(), name: "Bash".into(), input: json!({"command": "python3 sum.py --cap 1500"}) }]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: "1".into(), content: result.into(), is_error: false }]),
        ]
    }

    #[test]
    fn figures_nobody_saw_are_named_and_worked_out_ones_are_not() {
        let turn = after("rows 33522 [100,200]\ntrips 8002, 10 late\npence 2270737\nhours 122.2194\nshare 0.87512\nR1509 2026-05-27");
        let not_seen = |answer: &str| in_answer(&turn, 1, answer);
        // However it is written, rounded or scaled.
        for fine in [
            "**8,002** trips and £22,707.37, over 33 522 rows (33.522, 33'522).",
            "122.2 hours, 87.5 %, capped at £15.00 = 1500 pence; 100 of 200; about 33,500 rows.",
            "See `run 98765`, /tmp/x/4711/out, B14999, #1a2b34 and build-20991. 12 of 40, step 3.\n```\nport 9999\n```",
        ] {
            assert_eq!(not_seen(fine), Vec::<String>::new(), "{fine}");
        }
        assert_eq!(not_seen("There were 1000 trips by 500 riders and we took £10,000, 8003 in all."), ["1000", "500", "10,000", "8003"]);
        assert_eq!(not_seen("We took 10 000 kr."), ["10 000"]);
        // Talk without work is not held up, nor work that was cleared away.
        assert!(in_answer(&turn[..1], 0, "It opened in 1889.").is_empty());
        let mut cleared = turn.clone();
        cleared.push(Message::user_blocks(vec![Block::ToolResult { tool_use_id: "2".into(), content: format!("{} Read(…)]", crate::compaction::MASKED_PREFIX), is_error: false }]));
        assert!(in_answer(&cleared, 1, "There were 1000 trips.").is_empty());
        // Being told about a figure does not make it seen.
        let mut told = turn.clone();
        told.push(Message::user_text(crate::witness::message(&[fact(&["7777".into()])], "")));
        assert_eq!(in_answer(&told, 1, "7777 trips."), ["7777"]);
    }

    #[test]
    fn a_source_nobody_opened_is_named() {
        let mut turn = after("1. Leaflet\n   https://www.health.example.org/leaflet/12\n");
        turn.push(Message::assistant_blocks(vec![Block::ToolUse { id: "3".into(), name: "Write".into(), input: json!({"content": "https://made.up.org/paper"}) }]));
        let answer = "See [the leaflet](https://health.example.org/leaflet/12/), https://made.up.org/paper. It runs at http://localhost:5173 and http://127.0.0.1:80/.";
        assert_eq!(in_answer(&turn, 1, answer), ["https://made.up.org/paper"]);
    }
}
