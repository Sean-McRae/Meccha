//! Context management for indefinitely long runs: observation masking
//! (old tool outputs cleared to a stub before anything is summarized), what
//! survives a compaction verbatim (the user's requests, edited files, a
//! recent tail of the conversation), the summary message layout, a
//! summary-free fallback, and spilling oversized tool outputs to files.
//!
//! Repeated compactions must not decay into a summary of a summary: the
//! deterministic sections are carried forward exactly, the model's summary
//! is asked to fold the previous one in without losing specifics, and the
//! persisted mission/todo/task ledger (re-injected into every system prompt)
//! stays the source of truth for open work.

use crate::provider::{Block, Message};
use std::path::{Path, PathBuf};

pub const SUMMARY_OPEN: &str = "<conversation_summary>";
pub const SUMMARY_CLOSE: &str = "</conversation_summary>";
const REQUESTS_HEADING: &str = "## User requests (verbatim, oldest first)";
const FILES_HEADING: &str = "## Files edited this session";
pub const SUMMARY_HEADING: &str = "## Summary";

/// Requests kept verbatim: the first few (the original task) and the latest.
const KEEP_FIRST_REQUESTS: usize = 4;
const KEEP_LAST_REQUESTS: usize = 16;
const MAX_REQUEST_CHARS: usize = 2_000;
const MAX_FILES: usize = 80;
/// Cap on an earlier summary carried into a summary-free fallback.
const MAX_CARRIED_SUMMARY_CHARS: usize = 12_000;

/// The system prompt for the summarizer.
pub const SUMMARIZER_SYSTEM: &str = "You compress long coding-agent conversations into high-signal handoff notes so the work can continue for hours or days. Preserve: the user's goals and constraints, decisions made and why, verified facts and evidence (exact numbers, error messages, test names), key findings, files created/edited with exact paths, commands and results (pass/fail), artifacts, unresolved bugs, blockers, open questions, and the next concrete steps. Do not invent anything. If the transcript starts with an earlier summary, fold it in: carry forward every still-relevant fact, path, decision and open item from it with its specifics intact; drop only what is resolved or superseded. Never restate specifics in vaguer words. Output concise Markdown with sections: Goal, Current state, Key findings and evidence, Decisions, Files/artifacts, Verification, Open issues/blockers, Next steps. A persisted mission/task ledger is the source of truth and survives compaction; never mark work complete just because history was summarized.";

pub fn approx_tokens(message: &Message) -> usize {
    crate::agent::estimate_tokens("", std::slice::from_ref(message))
}

pub fn is_summary(message: &Message) -> bool {
    message.role == "user" && message.text().trim_start().starts_with(SUMMARY_OPEN)
}

/// Index where the verbatim tail starts: the earliest assistant message such
/// that it and everything after it fit in `budget_tokens`. Starting at an
/// assistant message keeps every tool result next to its call (and the
/// history alternating after the summary). `messages.len()` when nothing fits.
pub fn tail_start(messages: &[Message], budget_tokens: usize) -> usize {
    let mut used = 0usize;
    let mut best = messages.len();
    for index in (0..messages.len()).rev() {
        used += approx_tokens(&messages[index]);
        if used > budget_tokens {
            break;
        }
        if messages[index].role == "assistant" && index > 0 {
            best = index;
        }
    }
    best
}

fn section<'a>(text: &'a str, heading: &str) -> Option<&'a str> {
    let start = text.find(heading)? + heading.len();
    let rest = &text[start..];
    let end = rest
        .find("\n## ")
        .or_else(|| rest.find(SUMMARY_CLOSE))
        .unwrap_or(rest.len());
    Some(rest[..end].trim())
}

/// The model-written part of an earlier summary message.
pub fn previous_summary_body(message: &Message) -> String {
    let text = message.text();
    if let Some(body) = section(&text, SUMMARY_HEADING) {
        return body.to_string();
    }
    // Older layout: everything inside the tags after the preamble line.
    text.replace(SUMMARY_OPEN, "")
        .replace(SUMMARY_CLOSE, "")
        .replace("This summary replaces earlier messages. Treat it as accurate context.", "")
        .trim()
        .to_string()
}

/// Which compaction this is (1-based), from the earlier summary.
pub fn next_compaction_number(messages: &[Message]) -> usize {
    messages
        .iter()
        .find(|m| is_summary(m))
        .and_then(|m| {
            let text = m.text();
            let at = text.find("(compaction ")? + "(compaction ".len();
            text[at..].split(')').next()?.trim().parse::<usize>().ok()
        })
        .unwrap_or(0)
        + 1
}

/// Harness-generated user messages that are not the user's own words.
fn is_injected(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with('<')
        || t.starts_with("Stop hook feedback")
        || t.starts_with("Auto-review findings")
        || t.starts_with("Your final response did not match")
        || t.starts_with("Repeated tool call")
}

/// The user's own requests in `messages`, verbatim (steering included),
/// following any carried forward by an earlier summary.
pub fn user_requests(messages: &[Message]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for message in messages {
        if message.role != "user" {
            continue;
        }
        if is_summary(message) {
            let text = message.text();
            if let Some(list) = section(&text, REQUESTS_HEADING) {
                let mut current = String::new();
                for line in list.lines() {
                    if let Some(item) = line.strip_prefix("- ") {
                        if item.starts_with("… ") && item.ends_with("requests omitted") {
                            continue;
                        }
                        if !current.is_empty() {
                            out.push(std::mem::take(&mut current));
                        }
                        current = item.to_string();
                    } else if line.starts_with("  ") && !current.is_empty() {
                        current.push('\n');
                        current.push_str(&line[2..]);
                    }
                }
                if !current.is_empty() {
                    out.push(current);
                }
            }
            continue;
        }
        if message.content.iter().any(|b| matches!(b, Block::ToolResult { .. })) {
            continue;
        }
        let text = message.prompt_text();
        let text = text.split("\n\n<session_resumed>").next().unwrap_or("").trim();
        let text = match text.strip_prefix("<steer>").and_then(|t| t.strip_suffix("</steer>")) {
            Some(steer) => format!("(steering) {}", steer.trim()),
            None if text.is_empty() || is_injected(text) => continue,
            None => text.to_string(),
        };
        out.push(clip(&text, MAX_REQUEST_CHARS));
    }
    out
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push_str(" …[clipped]");
        out
    }
}

fn request_lines(requests: &[String]) -> String {
    let mut out = String::new();
    let skip = requests.len().saturating_sub(KEEP_FIRST_REQUESTS + KEEP_LAST_REQUESTS);
    for (index, request) in requests.iter().enumerate() {
        if skip > 0 && index == KEEP_FIRST_REQUESTS {
            out.push_str(&format!("- … {skip} intermediate requests omitted\n"));
        }
        if skip > 0 && index >= KEEP_FIRST_REQUESTS && index < KEEP_FIRST_REQUESTS + skip {
            continue;
        }
        let mut lines = request.lines();
        out.push_str(&format!("- {}\n", lines.next().unwrap_or("")));
        for line in lines {
            out.push_str(&format!("  {line}\n"));
        }
    }
    out
}

/// The message that replaces compacted history.
pub fn summary_message(number: usize, requests: &[String], files: &[String], summary: &str) -> Message {
    let mut text = format!(
        "{SUMMARY_OPEN}\nThis summary replaces earlier messages (compaction {number}). Treat it as accurate context. The persisted mission, todos and tasks in the <turn_context> block are the source of truth for open work; the most recent messages follow verbatim.\n\n"
    );
    if !requests.is_empty() {
        text.push_str(REQUESTS_HEADING);
        text.push('\n');
        text.push_str(&request_lines(requests));
        text.push('\n');
    }
    if !files.is_empty() {
        text.push_str(FILES_HEADING);
        text.push('\n');
        let skip = files.len().saturating_sub(MAX_FILES);
        if skip > 0 {
            text.push_str(&format!("- … {skip} more\n"));
        }
        for file in files.iter().skip(skip) {
            text.push_str(&format!("- {file}\n"));
        }
        text.push('\n');
    }
    text.push_str(SUMMARY_HEADING);
    text.push('\n');
    text.push_str(summary.trim());
    text.push_str(&format!("\n{SUMMARY_CLOSE}"));
    Message::user_text(text)
}

/// Transcript of the part being compacted, with an earlier summary reduced
/// to its model-written body (the verbatim sections are carried separately).
pub fn transcript(prefix: &[Message], max_chars: usize) -> String {
    let messages: Vec<Message> = prefix
        .iter()
        .map(|m| {
            if is_summary(m) {
                Message::user_text(format!("Earlier summary (fold this in):\n{}", previous_summary_body(m)))
            } else {
                m.clone()
            }
        })
        .collect();
    let text = crate::sessions::transcript_for_summary(&messages);
    if text.chars().count() > max_chars {
        crate::tools::truncate_text(&text, max_chars)
    } else {
        text
    }
}

/// A summary written without the model (it failed or returned nothing):
/// the earlier summary carried forward plus the last things the assistant
/// said before the cut. Lossy, but the run keeps going.
pub fn fallback_summary(prefix: &[Message], reason: &str) -> String {
    let mut out = format!(
        "(The automatic summary was unavailable: {reason}. Older messages were dropped; the earlier summary and the last assistant notes before the cut are kept below. Re-check files and the mission ledger before relying on details.)\n"
    );
    if let Some(previous) = prefix.iter().find(|m| is_summary(m)) {
        out.push_str("\n### Earlier summary\n");
        out.push_str(&clip(&previous_summary_body(previous), MAX_CARRIED_SUMMARY_CHARS));
        out.push('\n');
    }
    let notes: Vec<String> = prefix
        .iter()
        .rev()
        .filter(|m| m.role == "assistant")
        .map(|m| m.text())
        .filter(|t| !t.trim().is_empty())
        .take(6)
        .collect();
    if !notes.is_empty() {
        out.push_str("\n### Last assistant notes before the cut (oldest first)\n");
        for note in notes.iter().rev() {
            out.push_str(&format!("- {}\n", clip(note.trim(), 1_500).replace('\n', "\n  ")));
        }
    }
    out
}

/// Opens a tool result whose body was cleared by [`mask_old_observations`].
pub const MASKED_PREFIX: &str = "[Output cleared to save context:";
/// Tool results shorter than this are kept: the stub would save little.
pub const MASK_MIN_CHARS: usize = 600;

/// Tools whose results are observations of the world that can be produced
/// again (by re-reading or re-running). Others (subagent reports, the
/// user's answers, skill instructions, ledger updates) are kept.
fn is_reproducible(tool: &str) -> bool {
    matches!(
        tool,
        "Read" | "Grep" | "Glob" | "Bash" | "BashOutput" | "WebFetch" | "WebSearch" | "Edit" | "MultiEdit"
            | "Write" | "NotebookEdit" | "ToolSearch" | "ListMcpResourcesTool" | "ReadMcpResourceTool"
    ) || tool.starts_with("mcp__")
}

/// `Read(file_path="src/a.rs", offset=100)`: the call's identifying
/// arguments, short.
pub fn call_brief(tool: &str, input: &serde_json::Value) -> String {
    const KEYS: &[&str] = &[
        "file_path", "notebook_path", "path", "pattern", "command", "url", "query", "task_id", "glob", "type",
        "output_mode", "offset", "limit", "head_limit",
    ];
    let Some(object) = input.as_object() else { return tool.to_string() };
    let mut keys: Vec<&str> = KEYS.iter().copied().filter(|k| object.contains_key(*k)).collect();
    if keys.is_empty() {
        keys = object.keys().map(String::as_str).take(2).collect();
    }
    let args: Vec<String> = keys
        .into_iter()
        .take(4)
        .filter_map(|key| {
            let value = match &object[key] {
                serde_json::Value::String(text) => {
                    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    format!("{:?}", clip(&one_line, 120))
                }
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                _ => return None,
            };
            Some(format!("{key}={value}"))
        })
        .collect();
    format!("{tool}({})", args.join(", "))
}

/// A path the output says the full text was saved to, if any.
fn saved_output_path(content: &str) -> Option<String> {
    for marker in ["/tool-output/", "/background/"] {
        let Some(at) = content.find(marker) else { continue };
        let start = content[..at].rfind(char::is_whitespace).map(|i| i + 1).unwrap_or(0);
        let rest = &content[at..];
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, ']' | ')' | ',' | '"')).unwrap_or(rest.len());
        let path = content[start..at + end].trim_end_matches(['.', ':', ';']);
        if path.starts_with('/') || path.contains(":\\") {
            return Some(path.to_string());
        }
    }
    None
}

/// The stub left in place of a cleared tool result.
fn mask_stub(tool: &str, input: &serde_json::Value, content: &str, is_error: bool) -> String {
    let rerun = if matches!(tool, "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit") {
        "Read the file again to see its current text"
    } else {
        "Run the call again (or Read the saved file) to see it"
    };
    let mut stub = format!(
        "{MASKED_PREFIX} {} {} {} chars over {} lines. {rerun}.",
        call_brief(tool, input),
        if is_error { "failed with" } else { "returned" },
        crate::tools::thousands(content.chars().count()),
        crate::tools::thousands(content.lines().count()),
    );
    if let Some(path) = saved_output_path(content) {
        stub.push_str(&format!(" Full output: {path}"));
    }
    stub.push(']');
    stub
}

/// Observation masking: replace the bodies of reproducible tool results
/// in `messages[..keep_from]` (everything older than the verbatim tail)
/// with a short stub naming the call, so the model can re-run or re-read
/// it. Calls, the model's own text and small results stay. Returns how
/// many results were cleared and the characters freed.
pub fn mask_old_observations(messages: &mut [Message], keep_from: usize) -> (usize, usize) {
    let calls: std::collections::HashMap<String, (String, serde_json::Value)> = messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| match b {
            Block::ToolUse { id, name, input } => Some((id.clone(), (name.clone(), input.clone()))),
            _ => None,
        })
        .collect();
    let (mut masked, mut freed) = (0, 0);
    let end = keep_from.min(messages.len());
    for message in messages[..end].iter_mut() {
        for block in message.content.iter_mut() {
            let Block::ToolResult { tool_use_id, content, is_error } = block else { continue };
            if content.chars().count() < MASK_MIN_CHARS || content.starts_with(MASKED_PREFIX) {
                continue;
            }
            let Some((tool, input)) = calls.get(tool_use_id.as_str()) else { continue };
            if !is_reproducible(tool) {
                continue;
            }
            let stub = mask_stub(tool, input, content, *is_error);
            if stub.len() >= content.len() {
                continue;
            }
            freed += content.len() - stub.len();
            *content = stub;
            masked += 1;
        }
    }
    (masked, freed)
}

/// Last-resort shrink: cut every tool result longer than `max_chars` to a
/// head and tail. Returns how many were cut.
pub fn trim_tool_results(messages: &mut [Message], max_chars: usize) -> usize {
    let mut trimmed = 0;
    for message in messages.iter_mut() {
        for block in message.content.iter_mut() {
            if let Block::ToolResult { content, .. } = block {
                if content.chars().count() > max_chars {
                    *content = crate::tools::truncate_text(content, max_chars);
                    trimmed += 1;
                }
            }
        }
    }
    trimmed
}

/// Largest tool output (in chars) kept inline for a context window of
/// `context_window` tokens: about a tenth of the window, within bounds.
pub fn inline_output_limit(context_window: usize) -> usize {
    (context_window.saturating_mul(4) / 10).clamp(4_000, 50_000)
}

/// Spill an oversized tool output to `<session_dir>/tool-output/` and return
/// a preview (head and tail) with the file path. `None` when it fits or the
/// file cannot be written (the caller then truncates).
pub fn spill_tool_output(session_dir: &Path, tool: &str, output: &str, limit: usize) -> Option<(String, PathBuf)> {
    let total = output.chars().count();
    if total <= limit {
        return None;
    }
    let dir = session_dir.join("tool-output");
    std::fs::create_dir_all(&dir).ok()?;
    let slug: String = tool
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .take(32)
        .collect();
    let path = dir.join(format!("{slug}-{}.txt", uuid::Uuid::new_v4().simple()));
    std::fs::write(&path, output).ok()?;
    let shown = crate::tools::line_preview(output, limit.saturating_sub(400).max(1_000));
    let n = crate::tools::thousands;
    let preview = format!(
        "{}\n\n[output too large for context: showing lines 1–{} and {}–{} of {} ({} chars). The full output is saved to {}: Read(file_path=\"{}\", offset={}) shows the omitted lines, or Grep it]",
        shown.text,
        n(shown.head_lines),
        n(shown.tail_from + 1),
        n(shown.total_lines),
        n(shown.total_lines),
        n(total),
        path.display(),
        path.display(),
        shown.head_lines + 1
    );
    Some((preview, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool_round(i: usize, size: usize) -> Vec<Message> {
        vec![
            Message::assistant_blocks(vec![Block::ToolUse { id: format!("t{i}"), name: "Bash".into(), input: json!({"command": "ls"}) }]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: format!("t{i}"), content: "x".repeat(size), is_error: false }]),
        ]
    }

    #[test]
    fn tail_starts_at_an_assistant_message_within_budget() {
        let mut messages = vec![Message::user_text("do the thing")];
        for i in 0..10 {
            messages.extend(tool_round(i, 400));
        }
        let start = tail_start(&messages, 350);
        assert_eq!(messages[start].role, "assistant");
        let kept: usize = messages[start..].iter().map(approx_tokens).sum();
        assert!(kept <= 350, "{kept}");
        assert!(start > 1 && start < messages.len());
        // Nothing fits: empty tail.
        assert_eq!(tail_start(&messages, 10), messages.len());
    }

    #[test]
    fn verbatim_sections_survive_many_compactions() {
        let mut history = vec![Message::user_text("Port the parser to Rust.\nKeep the API stable.")];
        let mut files = vec!["src/parser.rs".to_string()];
        for n in 1..=12 {
            history.push(Message::assistant_text(format!("working {n}")));
            history.push(Message::user_text(format!("<steer>\nfocus on case {n}\n</steer>")));
            history.push(Message::user_text("<mission_continuation>\nkeep going\n</mission_continuation>"));
            let requests = user_requests(&history);
            files.push(format!("src/case{n}.rs"));
            let summary = summary_message(next_compaction_number(&history), &requests, &files, &format!("Summary body {n}"));
            history = vec![summary];
        }
        let text = history[0].text();
        assert!(text.contains("(compaction 12)"), "{text}");
        assert!(text.contains("- Port the parser to Rust.\n  Keep the API stable.\n"), "{text}");
        assert!(text.contains("(steering) focus on case 12"));
        assert!(text.contains("(steering) focus on case 1\n"), "the earliest requests are kept: {text}");
        assert!(!text.contains("mission_continuation"));
        assert!(text.contains("src/case12.rs") && text.contains("src/parser.rs"));
        assert!(previous_summary_body(&history[0]).starts_with("Summary body 12"));
        // The model never sees the verbatim sections, only the earlier body.
        let t = transcript(&history, 100_000);
        assert!(t.contains("Summary body 12") && !t.contains("Port the parser"), "{t}");
    }

    #[test]
    fn fallback_summary_carries_the_previous_one_and_recent_notes() {
        let prefix = vec![
            summary_message(3, &["task".into()], &[], "Found the bug in lexer.rs:120."),
            Message::assistant_text("Fixed lexer; next: run the fuzz suite."),
        ];
        let text = fallback_summary(&prefix, "HTTP 400");
        assert!(text.contains("HTTP 400"));
        assert!(text.contains("lexer.rs:120"));
        assert!(text.contains("next: run the fuzz suite"));
    }

    #[test]
    fn huge_outputs_spill_to_a_file_with_a_preview() {
        let dir = tempfile::tempdir().unwrap();
        let output: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let (preview, path) = spill_tool_output(dir.path(), "mcp__db__query", &output, 8_000).unwrap();
        assert!(preview.chars().count() < 9_000);
        assert!(preview.starts_with("line 0\n"));
        assert!(preview.contains("\nline 19999\n\n[output too large for context: showing lines 1–"), "{preview}");
        // The footer names the omitted range and the exact offset to read next.
        let head = preview.lines().take_while(|l| l.starts_with("line ")).count();
        assert!(preview.contains(&format!("[… lines {}–", crate::tools::thousands(head + 1))), "{preview}");
        assert!(preview.contains(&format!("offset={})", head + 1)), "{preview}");
        assert!(preview.contains(&path.display().to_string()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), output);
        assert!(spill_tool_output(dir.path(), "Bash", "small", 8_000).is_none());
        assert_eq!(inline_output_limit(8_000), 4_000);
        assert_eq!(inline_output_limit(524_288), 50_000);
    }

    #[test]
    fn old_observations_become_stubs_that_say_how_to_get_them_back() {
        let call = |id: &str, name: &str, input: serde_json::Value| {
            Message::assistant_blocks(vec![Block::ToolUse { id: id.into(), name: name.into(), input }])
        };
        let result = |id: &str, content: String, is_error: bool| {
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: id.into(), content, is_error }])
        };
        let big = "out\n".repeat(400);
        let mut messages = vec![
            Message::user_text("go"),
            call("r", "Read", json!({"file_path": "/w/src/main.rs", "offset": 1})),
            result("r", big.clone(), false),
            call("b", "Bash", json!({"command": "cargo   test\n --lib", "timeout": 600000})),
            result("b", format!("{big}\n[full output saved to /s/tool-output/abc.txt]"), true),
            call("a", "Agent", json!({"description": "audit", "prompt": "look"})),
            result("a", big.clone(), false),
            call("t", "TodoWrite", json!({"todos": []})),
            result("t", "Updated 1 todos".into(), false),
            call("g", "Grep", json!({"pattern": "fn main"})),
            result("g", big.clone(), false),
        ];
        let (masked, freed) = mask_old_observations(&mut messages, 9);
        assert_eq!(masked, 2);
        assert!(freed > 2 * (big.len() - 300), "{freed}");
        let text = |i: usize| match &messages[i].content[0] {
            Block::ToolResult { content, .. } => content.clone(),
            _ => unreachable!(),
        };
        assert_eq!(
            text(2),
            "[Output cleared to save context: Read(file_path=\"/w/src/main.rs\", offset=1) returned 1,600 chars over 400 lines. Read the file again to see its current text.]"
        );
        assert!(text(4).starts_with("[Output cleared to save context: Bash(command=\"cargo test --lib\") failed with"), "{}", text(4));
        assert!(text(4).ends_with("Full output: /s/tool-output/abc.txt]"), "{}", text(4));
        assert_eq!(text(6), big, "a subagent's report cannot be re-run cheaply");
        assert_eq!(text(8), "Updated 1 todos");
        assert_eq!(text(10), big, "the recent tail is kept");
        // Running it again changes nothing.
        let before = serde_json::to_string(&messages).unwrap();
        assert_eq!(mask_old_observations(&mut messages, 9), (0, 0));
        assert_eq!(serde_json::to_string(&messages).unwrap(), before);
    }

    #[test]
    fn trimming_cuts_only_long_tool_results() {
        let mut messages = tool_round(1, 10_000);
        messages.extend(tool_round(2, 100));
        assert_eq!(trim_tool_results(&mut messages, 2_000), 1);
        assert!(approx_tokens(&messages[1]) < 700);
    }
}
