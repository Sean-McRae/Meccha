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
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const SUMMARY_OPEN: &str = "<conversation_summary>";
pub const SUMMARY_CLOSE: &str = "</conversation_summary>";
const REQUESTS_HEADING: &str = "## User requests (verbatim, oldest first)";
const FILES_HEADING: &str = "## Files edited this session";
pub const SUMMARY_HEADING: &str = "## Summary";
pub const HISTORY_HEADING: &str = "## History (exact messages in the session log; History(action=\"show\", id=…) reads one, History(action=\"grep\", pattern=…) searches them)";
pub const NOTES_HEADING: &str = "## Your notes to self (written during the work, carried verbatim across compactions)";
pub const WORK_HEADING: &str = "## What the harness saw this part do (mechanical, from the record; History(action=\"show\", id=\"call:<id>\") returns any exact result)";
const WORK_ITEM_CHARS: usize = 160;
const MAX_HISTORY_LINES: usize = 8;
/// How the model says which of its notes have had their day.
const NOTES_SETTLED: &str = "notes settled:";
/// Opens the instruction appended to the history for a cache-sharing
/// summary request (see [`compaction_instruction`]).
pub const COMPACTION_OPEN: &str = "<compaction_request>";
pub const COMPACTION_CLOSE: &str = "</compaction_request>";
/// Opens the harness block re-attached after a compaction.
pub const REHYDRATED_OPEN: &str = "<rehydrated_context>";
pub const REHYDRATED_CLOSE: &str = "</rehydrated_context>";

/// How the polished reading of a request follows the words as typed.
const READ_AS: &str = "(reworded for you as) ";
/// The question a message answered, on a line of its own under it.
const ANSWERS: &str = "(answering) ";
/// Closes the list when messages had to be left out, with how many.
const LEFT_OUT: &str = " of the person's messages left out here; History(action=\"grep\") finds them";
/// Stands where the middle of a long message was cut out.
const CUT: &str = "[… cut here; History(action=\"grep\") finds the rest …]";
/// The least of a message worth keeping when space is short.
const LEAST_OF_ONE: usize = 240;
const MAX_FILES: usize = 80;

/// The system prompt for the summarizer.
pub fn summarizer_system() -> String {
    "You compress long coding-agent conversations into high-signal handoff notes so the work can continue for hours or days. Preserve: the user's goals and constraints, decisions made and why, verified facts and evidence (exact numbers, error messages, test names), key findings, files created/edited with exact paths, commands and results (pass/fail), artifacts, unresolved bugs, blockers, open questions, and the next concrete steps. Do not invent anything. If the transcript starts with an earlier summary, fold it in: carry forward everything of it that still matters and is not kept beside it, with its specifics intact; drop only what is resolved or superseded. Never restate specifics in vaguer words. Output concise Markdown with these sections, each heading with its number in front (`## 3 …`), in whatever language you write: {sections}. Under Tried and failed goes one line for every way that did not work, also one ruled out by looking or thinking: what was tried, why it failed, what showed it. Meccha keeps those lines word for word from then on, so write only new ones; when a kept one (W1, W2, …) works after all, write `works after all: W2` there. The lines under Key findings and evidence and under Decisions are kept word for word too, as notes (N1, N2, …) beside those you wrote to yourself: one line for each that is new or has changed, with the exact value and where it was seen, or with what was decided and why. Where some notes are settled and of no more use, or one line can stand for several, write on a line of its own `notes settled: N1, N4`, with ` -> ` and that one line behind it if something of them must stay. A persisted mission/task ledger is the source of truth and survives compaction; never mark work complete just because history was summarized.".replace("{sections}", &crate::told::asked_for())
}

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
    // At the start of a line: the person's own words are indented, so a
    // heading they wrote is never taken for one of these.
    let start = text.match_indices(heading).map(|(at, _)| at).find(|at| *at == 0 || text[..*at].ends_with('\n'))? + heading.len();
    let rest = &text[start..];
    // The model-written summary is the last section and may hold `## `
    // headings of its own: it runs to the closing tag.
    let end = if heading == SUMMARY_HEADING {
        rest.find(SUMMARY_CLOSE)
    } else {
        // What is put back after the lists is none of their lines.
        ["\n## ", SUMMARY_CLOSE, REHYDRATED_OPEN].iter().filter_map(|end| rest.find(end)).min()
    }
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

/// What the person said in `messages`, word for word and whole (what they
/// sent while a turn ran, their answers and their notes on a refused call
/// too), after what an earlier summary carries. A request that went out
/// polished has that reading on lines of its own.
pub fn user_requests(messages: &[Message]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut calls: std::collections::HashMap<&str, &str> = Default::default();
    let mut asked: Option<String> = None;
    for message in messages {
        if message.role == "assistant" {
            asked = question_in(message);
        }
        for block in &message.content {
            match block {
                Block::ToolUse { id, name, .. } => {
                    calls.insert(id, name);
                }
                Block::ToolResult { tool_use_id, content, .. } => out.extend(said_in_result(calls.get(tool_use_id.as_str()).copied().unwrap_or(""), content)),
                _ => {}
            }
        }
        if is_summary(message) {
            out.extend(carried(&message.text(), REQUESTS_HEADING).into_iter().filter(|item| !item.ends_with(LEFT_OUT) && !(item.starts_with("… ") && item.ends_with("requests omitted"))));
            continue;
        }
        let Some(said) = message.person_said() else { continue };
        let mut said = if message.is_steer() { format!("(steering) {said}") } else { said };
        // "Yes, those too" says nothing once the question is gone.
        if let Some(asked) = asked.take() {
            said.push_str(&format!("\n{ANSWERS}{asked}"));
        }
        out.push(match message.reworded() {
            Some(reading) => format!("{said}\n{READ_AS}{reading}"),
            None => said,
        });
    }
    out
}

/// The question an answer of the agent's ends on: of its last lines the one
/// that asks, in any script.
fn question_in(message: &Message) -> Option<String> {
    if message.content.iter().any(|b| matches!(b, Block::ToolUse { .. })) {
        return None;
    }
    let text = message.text();
    let asks = text.lines().rev().map(str::trim).filter(|l| !l.is_empty()).take(6).find(|l| l.contains(['?', '？', '؟', '՞']))?;
    Some(ends_of(asks, LEAST_OF_ONE * 2).replace('\n', " "))
}

/// The person's words inside a tool result: an answer to a question, or
/// what they said when they refused a call.
fn said_in_result(tool: &str, content: &str) -> Option<String> {
    let said = match tool {
        "AskUserQuestion" => format!("(answered) {}", content.strip_prefix("User answers:\n")?.trim()),
        _ if content.starts_with(crate::ui::USER_DENIED_PREFIX) => format!("(refusing {tool}) {}", content.split_once(" The user said: ")?.1.trim()),
        _ => return None,
    };
    Some(said)
}

/// The items of one of the lists an earlier summary carries.
pub(crate) fn carried(text: &str, heading: &str) -> Vec<String> {
    items(section(text, heading).unwrap_or(""))
}

fn items(list: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in list.lines() {
        if let Some(item) = line.strip_prefix("- ") {
            out.push(item.to_string());
        } else if let Some(last) = out.last_mut() {
            last.push('\n');
            last.push_str(line.strip_prefix("  ").unwrap_or(line));
        }
    }
    out
}

fn item(text: &str) -> String {
    format!("- {}\n", text.trim_end().replace('\n', "\n  "))
}

/// What the person said, as it goes into the summary.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub requests: Vec<String>,
    /// Messages of theirs no longer in the list, in all compactions.
    pub left_out: usize,
}

impl Said {
    /// What `messages` hold of it, whole.
    pub fn in_messages(messages: &[Message]) -> Self {
        let summary = messages.iter().find(|m| is_summary(m)).map(Message::text).unwrap_or_default();
        let left_out = carried(&summary, REQUESTS_HEADING).iter().filter_map(|item| item.strip_suffix(LEFT_OUT)?.trim_start_matches("… ").parse::<usize>().ok()).sum();
        Self { requests: user_requests(messages), left_out }
    }

    /// Leave out what stands whole among the standing wishes `held` right
    /// below: it would be there twice. The first request and the last stay.
    pub fn settle(&mut self, held: &[String]) {
        let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let held: Vec<String> = held.iter().map(|text| flat(text)).collect();
        let last = self.requests.len().saturating_sub(1);
        let mut i = 0;
        self.requests.retain(|request| {
            let typed = request.split(&format!("\n{READ_AS}")).next().unwrap_or(request);
            let typed = typed.split(&format!("\n{ANSWERS}")).next().unwrap_or(typed);
            let typed = flat(typed.strip_prefix("(steering) ").unwrap_or(typed));
            let keep = i == 0 || i == last || typed.is_empty() || !held.iter().any(|text| text.contains(&typed));
            i += 1;
            keep
        });
    }

    /// Fit the requests into `budget` bytes. True when words of theirs had
    /// to go. The short ones stay whole and the long ones give: polished
    /// readings go first, then the middle of the longest, then all but the
    /// last of those that read the same but for a number, then those that
    /// say the least that nothing after them says: a later word counts for
    /// more than the one it changes.
    pub fn fit(&mut self, budget: usize) -> bool {
        let size = |requests: &[String], most: usize| requests.iter().map(|r| r.len().min(most) + 4).sum::<usize>();
        if size(&self.requests, usize::MAX) <= budget {
            return false;
        }
        for request in self.requests.iter_mut() {
            if let Some(at) = request.find(&format!("\n{READ_AS}")) {
                request.truncate(at);
            }
        }
        if size(&self.requests, usize::MAX) <= budget {
            return false;
        }
        if size(&self.requests, LEAST_OF_ONE) > budget {
            let mut later: std::collections::HashSet<Vec<String>> = Default::default();
            let before = self.requests.len();
            let mut kept: Vec<String> = std::mem::take(&mut self.requests).into_iter().rev().filter(|r| later.insert(words_of(r).into_iter().filter(|w| !w.chars().all(char::is_numeric)).collect())).collect();
            kept.reverse();
            self.left_out += before - kept.len();
            self.requests = kept;
        }
        if size(&self.requests, LEAST_OF_ONE) > budget {
            // How much each says that none after it does.
            let mut later: std::collections::HashSet<String> = Default::default();
            let mut order: Vec<(usize, usize)> = self.requests.iter().enumerate().rev().map(|(i, r)| (words_of(r).into_iter().filter(|w| later.insert(w.clone())).count(), i)).collect();
            order.sort();
            let mut used = size(&self.requests, LEAST_OF_ONE);
            // What came first and what came last stay.
            let last = self.requests.len() - 1;
            let mut gone = std::collections::HashSet::new();
            for (_, i) in order.into_iter().filter(|(_, i)| *i != 0 && *i != last) {
                if used <= budget {
                    break;
                }
                used -= self.requests[i].len().min(LEAST_OF_ONE) + 4;
                gone.insert(i);
            }
            self.left_out += gone.len();
            let mut i = 0;
            self.requests.retain(|_| (!gone.contains(&i), i += 1).0);
        }
        // The most each may take so that together they fit.
        let (mut low, mut high) = (LEAST_OF_ONE, budget.max(LEAST_OF_ONE));
        while low + 1 < high {
            let middle = (low + high) / 2;
            if size(&self.requests, middle) <= budget { low = middle } else { high = middle }
        }
        for request in self.requests.iter_mut() {
            *request = ends_of(request, low);
        }
        true
    }

    fn sections(&self) -> String {
        let mut out = String::new();
        if !self.requests.is_empty() {
            out.push_str(&format!("{REQUESTS_HEADING}\n{}", self.requests.iter().map(|r| item(r)).collect::<String>()));
            if self.left_out > 0 {
                out.push_str(&item(&format!("… {}{LEFT_OUT}", self.left_out)));
            }
            out.push('\n');
        }
        out
    }
}

/// The characters all that is carried along may take, in the summary and in
/// the ledger behind it: a quarter of the window. It is the same after a
/// thousand steps as after ten, and so is the room left for the work.
/// `ratio` is what the server counts for a token as Meccha estimates it.
pub fn notes_room(context_window: usize, ratio: f64) -> usize {
    (context_window as f64 / ratio.max(0.5)) as usize
}

/// The bytes of a summary that may be the person's own words: a tenth of
/// the window.
pub fn said_budget(context_window: usize) -> usize {
    (context_window * 4 / 10).clamp(3_000, 100_000)
}

pub(crate) fn words_of(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// The start and the end of a text, together at most `max` bytes, cut
/// between words.
fn ends_of(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let half = max.saturating_sub(CUT.len() + 2) / 2;
    let (mut head, mut tail) = (half, text.len() - half);
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    // A language without spaces is cut between characters.
    let head = text[..head].rfind(char::is_whitespace).filter(|at| *at > half * 2 / 3).unwrap_or(head);
    let tail = text[tail..].find(char::is_whitespace).filter(|at| *at < half / 3).map_or(tail, |at| tail + at);
    format!("{}\n{CUT}\n{}", text[..head].trim_end(), text[tail..].trim_start())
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

/// The message that replaces compacted history.
pub fn summary_message(number: usize, requests: &[String], files: &[String], summary: &str) -> Message {
    summary_message_with(number, &Said { requests: requests.to_vec(), ..Default::default() }, "", files, &[], summary)
}

/// [`summary_message`] with the citable history lines (see
/// [`history_line`]): which exact messages each compaction covered, kept
/// by the harness so the ids survive whatever the model writes. `rules` is
/// the section of what the person wants kept to (`crate::rules`).
pub fn summary_message_with(number: usize, said: &Said, rules: &str, files: &[String], history: &[String], summary: &str) -> Message {
    let mut text = format!(
        "{SUMMARY_OPEN}\nThis summary replaces earlier messages (compaction {number}) of this same conversation, all of it one session: what it says was done, you did, and the person saw it. Treat it as accurate context. The persisted mission, todos and tasks in the <turn_context> blocks are the source of truth for open work; the most recent messages follow verbatim.\n\n"
    );
    text.push_str(&said.sections());
    if !rules.is_empty() {
        text.push_str(rules);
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
    if !history.is_empty() {
        text.push_str(HISTORY_HEADING);
        text.push('\n');
        for line in merged_history(history) {
            text.push_str(&format!("- {line}\n"));
        }
        text.push('\n');
    }
    text.push_str(SUMMARY_HEADING);
    text.push('\n');
    let summary = summary.trim();
    // Some models write the heading themselves.
    text.push_str(summary.strip_prefix(SUMMARY_HEADING).filter(|rest| rest.starts_with('\n')).unwrap_or(summary).trim_start());
    text.push_str(&format!("\n{SUMMARY_CLOSE}"));
    Message::from_meccha(text)
}

/// Transcript of the part being compacted, `messages[..end]`, with an
/// earlier summary reduced to its model-written body (the verbatim sections
/// are carried separately). Tool results are cut only as far as the room
/// asks for: what nobody has noted yet is lost with them.
pub fn transcript(messages: &[Message], end: usize, max_chars: usize) -> String {
    let used = matching_lines(messages, end);
    let messages: Vec<Message> = messages[..end]
        .iter()
        .map(|m| {
            if is_summary(m) {
                Message::user_text(format!("Earlier summary (fold this in):\n{}", previous_summary_body(m)))
            } else {
                m.clone()
            }
        })
        .collect();
    let text = [6_000, 3_000, 1_200].iter().map(|each| crate::sessions::transcript_with(&messages, *each, &used)).find(|text| text.chars().count() <= max_chars.min(120_000));
    let text = text.unwrap_or_else(|| crate::sessions::transcript_with(&messages, 1_200, &used));
    if text.chars().count() > max_chars {
        crate::tools::truncate_text(&text, max_chars)
    } else {
        text
    }
}

/// A summary written without the model (it failed or returned nothing):
/// the earlier summary carried forward plus the last things the assistant
/// said before the cut, in `budget` characters. Lossy, but the run keeps
/// going. One that was made this way too is taken apart, not put into
/// another: after ten of them the last one a model wrote still stands.
pub fn fallback_summary(prefix: &[Message], reason: &str, budget: usize) -> String {
    let previous = prefix.iter().find(|m| is_summary(m)).map(previous_summary_body).unwrap_or_default();
    let (head, said) = if previous.starts_with(WITHOUT_MODEL) { previous.split_once(LAST_SAID).unwrap_or((previous.as_str(), "")) } else { ("", "") };
    let earlier = if previous.starts_with(WITHOUT_MODEL) { head.split_once(EARLIER).map_or("", |(_, earlier)| earlier) } else { previous.as_str() };
    let mut out = format!(
        "{WITHOUT_MODEL}: {}. Older messages were dropped; the earlier summary and the last assistant notes before the cut are kept below. Re-check files and the mission ledger before relying on details.)\n",
        clip(reason, 200)
    );
    if !earlier.trim().is_empty() {
        // Its end says what comes next.
        out.push_str(&format!("{EARLIER}{}\n", ends_of(earlier.trim(), budget / 2)));
    }
    let mut notes: Vec<String> = items(said);
    notes.extend(prefix.iter().filter(|m| m.role == "assistant").map(|m| m.text().trim().to_string()).filter(|t| !t.is_empty()));
    let mut left = budget / 2;
    let mut last: Vec<String> = Vec::new();
    for note in notes.iter().rev().take(6) {
        let note = item(&ends_of(note, 1_500.min(budget / 4)));
        if note.len() > left {
            break;
        }
        left -= note.len();
        last.push(note);
    }
    if !last.is_empty() {
        last.reverse();
        out.push_str(&format!("{LAST_SAID}{}", last.concat()));
    }
    out
}

const WITHOUT_MODEL: &str = "(The automatic summary was unavailable";
const EARLIER: &str = "\n### Earlier summary\n";
const LAST_SAID: &str = "\n### Last assistant notes before the cut (oldest first)\n";

/// Whether a summary says next to nothing beside the one before it, as when a
/// model answers "OK": where the work is would be gone with it.
pub fn says_next_to_nothing(summary: &str, prefix: &[Message]) -> bool {
    let chars = summary.chars().count();
    chars < 120 && prefix.iter().find(|m| is_summary(m)).is_some_and(|m| previous_summary_body(m).chars().count() > chars * 4)
}

/// Opens a tool result whose body was cleared by [`mask_old_observations`].
pub const MASKED_PREFIX: &str = "[Meccha: output cleared to save context:";
/// Tool results shorter than this are kept: the stub would save little.
pub const MASK_MIN_CHARS: usize = 600;

/// Whether what a call returned still stands somewhere else: in the files it
/// read or wrote, or in the file all of it was saved to. What a command, a
/// page or a service said may never come again, and stays until a summary has
/// read it, as do subagent reports, the user's answers, skill instructions
/// and ledger updates.
fn stands_elsewhere(tool: &str, content: &str) -> bool {
    match tool {
        "Read" | "Grep" | "Glob" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "ToolSearch" => true,
        "Bash" | "BashOutput" | "WebFetch" | "WebSearch" | "ListMcpResourcesTool" | "ReadMcpResourceTool" => saved_output_path(content).is_some(),
        _ => tool.starts_with("mcp__") && saved_output_path(content).is_some(),
    }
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

/// The line of a failed tool result that says why: the first one naming an
/// error, else the last non-empty line (where a shell writes its exit).
pub(crate) fn failure_line(content: &str) -> Option<&str> {
    let lines: Vec<&str> = content.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let names = |l: &str| {
        let lower = l.to_ascii_lowercase();
        ["error", "failed", "failure", "panic", "fatal", "exception", "not found", "no such"].iter().any(|word| lower.contains(*word))
    };
    lines.iter().copied().find(|l| names(l)).or_else(|| lines.last().copied())
}

/// Tool calls the compacted part made, with whether each failed and the id
/// that recovers its full result (`History show call:<id>`). Mechanical: no
/// model, same input gives the same lines. Earlier summaries are skipped
/// (their calls are their own). Failures keep their first error line; the
/// rest stay as one line each. Failures win when only some fit; the chosen
/// items keep their original order.
pub fn work_done(messages: &[Message], limit: usize) -> Option<String> {
    struct Call {
        brief: String,
        id: String,
        failure: Option<String>,
        failed: bool,
    }
    let mut calls: Vec<Call> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for message in messages {
        if is_summary(message) {
            continue;
        }
        for block in &message.content {
            match block {
                Block::ToolUse { id, name, input } => {
                    if matches!(name.as_str(), "ContextStatus" | "Handoff") {
                        continue;
                    }
                    at.insert(id.as_str(), calls.len());
                    calls.push(Call { brief: clip(&call_brief(name, input), WORK_ITEM_CHARS), id: id.clone(), failure: None, failed: false });
                }
                Block::ToolResult { tool_use_id, content, is_error } => {
                    if let Some(&i) = at.get(tool_use_id.as_str()) {
                        if *is_error {
                            calls[i].failed = true;
                            calls[i].failure = failure_line(content).map(|l| clip(l, WORK_ITEM_CHARS));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if calls.is_empty() || limit == 0 {
        return None;
    }
    let mut keep: Vec<usize> = Vec::new();
    for i in (0..calls.len()).rev() {
        if keep.len() >= limit {
            break;
        }
        if calls[i].failed {
            keep.push(i);
        }
    }
    for i in (0..calls.len()).rev() {
        if keep.len() >= limit {
            break;
        }
        if !calls[i].failed {
            keep.push(i);
        }
    }
    keep.sort_unstable();
    keep.dedup();
    let mut out = String::from(WORK_HEADING);
    out.push('\n');
    for i in keep {
        let call = &calls[i];
        match (&call.failure, call.failed) {
            (Some(line), _) => out.push_str(&format!("- {} → failed: {} · call:{}\n", call.brief, line, call.id)),
            (None, true) => out.push_str(&format!("- {} → failed · call:{}\n", call.brief, call.id)),
            (None, false) => out.push_str(&format!("- {} → ok · call:{}\n", call.brief, call.id)),
        }
    }
    Some(out)
}

/// The notes a model wrote for itself during the work, with their numbers,
/// as they go into the summary; `more` says what is not shown of them.
/// `None` when there are none.
pub fn notes_section(notes: &[&(usize, String)], more: Option<String>) -> Option<String> {
    if notes.is_empty() && more.is_none() {
        return None;
    }
    let mut out = String::from(NOTES_HEADING);
    out.push('\n');
    out.extend(more.map(|more| item(&more)));
    out.extend(notes.iter().map(|(n, note)| item(&format!("N{n} {note}"))));
    out.push('\n');
    Some(out)
}

/// A summary without its lines on notes that are settled, and those: which
/// notes, and what is to stand in their place.
pub fn settled_notes(summary: &str) -> (String, Vec<(Vec<usize>, String)>) {
    let mut settled = Vec::new();
    let mut rest = Vec::new();
    for line in summary.lines() {
        let plain = line.trim().trim_start_matches(['-', '*', '•', '`', ' ']).trim_end_matches(['`', '*']);
        let named = plain.get(..NOTES_SETTLED.len()).filter(|start| start.eq_ignore_ascii_case(NOTES_SETTLED)).map(|_| &plain[NOTES_SETTLED.len()..]);
        let Some(named) = named else {
            rest.push(line);
            continue;
        };
        let (which, instead) = named.split_once("->").unwrap_or((named, ""));
        let which = which.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.strip_prefix(['N', 'n'])?.parse().ok()).collect();
        settled.push((which, instead.split_whitespace().collect::<Vec<_>>().join(" ")));
    }
    (rest.join("\n").trim().to_string(), settled)
}

/// `notes` without those settled since.
pub fn settle_notes(mut notes: Vec<(usize, String)>, settled: &[(Vec<usize>, String)]) -> Vec<(usize, String)> {
    for (which, instead) in settled {
        let before = notes.len();
        notes.retain(|(n, _)| !which.contains(n));
        if !instead.is_empty() && notes.len() < before {
            add_note(&mut notes, which.iter().copied().max().unwrap_or(0), instead);
        }
    }
    notes
}

/// Add a note under the next number, which is above `last` too.
pub fn add_note(notes: &mut Vec<(usize, String)>, last: usize, note: &str) {
    if !notes.iter().any(|(_, known)| known == note) {
        let n = notes.iter().map(|(n, _)| *n).max().unwrap_or(0).max(last) + 1;
        notes.push((n, note.to_string()));
    }
}

/// Add what a summary names as found or decided, but for what a note says
/// already in nearly the same words. Another number, a "not" or an opposite
/// makes it news. `mark` opens the notes that are added.
pub fn add_learned(notes: &mut Vec<(usize, String)>, last: usize, lines: &[String], mark: &str) {
    use crate::memory::same;
    for line in lines {
        let new: HashSet<String> = words_of(line).into_iter().collect();
        let known = |kept: &str| {
            let words: HashSet<String> = words_of(kept).into_iter().collect();
            new.intersection(&words).count() * 5 >= new.len() * 4 && same::apart(&same::Said::read(kept), &same::Said::read(line)).is_none()
        };
        // "None."
        if new.len() >= 3 && !notes.iter().any(|(_, kept)| known(kept)) {
            add_note(notes, last, &format!("{mark}{line}"));
        }
    }
}

/// All notes, oldest first: those `kept` on disk, and what the earlier
/// summary in `messages` holds that is not among them. Without a summary the
/// conversation is a new one, and what was kept is not its own.
pub fn notes_in(messages: &[Message], kept: &[(usize, String)]) -> Vec<(usize, String)> {
    let Some(summary) = messages.iter().find(|m| is_summary(m)) else { return Vec::new() };
    let mut out = kept.to_vec();
    for note in carried(&summary.text(), NOTES_HEADING).into_iter().filter(|note| !note.starts_with("… ")) {
        let numbered = note.strip_prefix('N').and_then(|note| note.split_once(' ')).and_then(|(n, text)| Some((n.parse::<usize>().ok()?, text)));
        match numbered {
            Some((n, _)) if out.iter().any(|(known, _)| *known == n) => {}
            Some((n, text)) => out.push((n, text.to_string())),
            None => add_note(&mut out, 0, &note),
        }
    }
    out
}

/// The characters of a summary that the next one carries on: all but the
/// files put back behind it.
pub fn carried_chars(text: &str) -> usize {
    text.find(&format!("\n{REHYDRATED_OPEN}")).unwrap_or(text.len())
}

/// The files of a long session in `room` characters: folders with many
/// become one line with their count.
pub fn folded_files(files: &[String], room: usize) -> Vec<String> {
    if files.iter().map(|f| f.chars().count() + 3).sum::<usize>() <= room {
        return files.to_vec();
    }
    let folder = |file: &str| file.rfind('/').map_or(String::new(), |at| file[..=at].to_string());
    let mut out: Vec<String> = Vec::new();
    let mut done = std::collections::HashSet::new();
    for file in files {
        let here = folder(file);
        let count = files.iter().filter(|other| folder(other) == here).count();
        if count <= 3 || here.is_empty() {
            out.push(file.clone());
        } else if done.insert(here.clone()) {
            out.push(format!("{here} · {count} files"));
        }
    }
    out
}

/// A path the output says the full text was saved to, if any.
fn saved_output_path(content: &str) -> Option<String> {
    for marker in ["/tool-output/", "/background/"] {
        let Some(at) = content.find(marker) else { continue };
        let start = content[..at].rfind(char::is_whitespace).map(|i| i + 1).unwrap_or(0);
        // A Windows path starts at its drive; the user's name in it often
        // has a space.
        let start = if cfg!(windows) { content[..at].rfind(":/").map_or(start, |i| i.saturating_sub(1)) } else { start };
        let rest = &content[at..];
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, ']' | ')' | ',' | '"')).unwrap_or(rest.len());
        let path = content[start..at + end].trim_end_matches(['.', ':', ';']);
        if meccha_sys::path::is_rooted(path) || path.contains(":\\") {
            return Some(path.to_string());
        }
    }
    None
}

/// Lines a stub or a shortened copy keeps of one output, and their length.
const MATCHING_LINES: usize = 3;
const MATCHING_LINE_CHARS: usize = 200;

/// For each long tool result in `messages[..end]`, by its call, the lines
/// that hold what the assistant said or wrote after it. They are proof for
/// that once the rest is gone; without them it doubts its own work, reads
/// everything again and reports it as unchecked. A word tells the more the
/// fewer lines of the output have it, in any language and kind of file.
pub fn matching_lines(messages: &[Message], end: usize) -> HashMap<String, Vec<String>> {
    let mut written: HashSet<String> = HashSet::new();
    let mut found = HashMap::new();
    for (index, message) in messages.iter().enumerate().rev() {
        for block in &message.content {
            match block {
                Block::ToolResult { tool_use_id, content, .. } if index < end && content.chars().count() >= MASK_MIN_CHARS && !content.starts_with(MASKED_PREFIX) => {
                    let lines = lines_with(content, &written);
                    if !lines.is_empty() {
                        found.insert(tool_use_id.clone(), lines);
                    }
                }
                Block::Text { text } if message.role == "assistant" => written.extend(words_of(text)),
                Block::ToolUse { input, .. } => written.extend(words_of(&input.to_string().replace("\\n", " "))),
                _ => {}
            }
        }
    }
    found
}

/// The lines of `output` that share its rarest words with `written`.
fn lines_with(output: &str, written: &HashSet<String>) -> Vec<String> {
    if written.is_empty() {
        return Vec::new();
    }
    let lines: Vec<(&str, HashSet<String>)> = output.lines().map(|l| (l, words_of(l).into_iter().filter(|w| w.len() > 2).collect())).collect();
    let mut lines_of: HashMap<&str, usize> = HashMap::new();
    for word in lines.iter().flat_map(|(_, words)| words) {
        *lines_of.entry(word).or_default() += 1;
    }
    let mut best: Vec<(f64, usize)> = lines
        .iter()
        .enumerate()
        .map(|(at, (_, words))| (words.iter().filter(|w| written.contains(*w)).map(|w| 1.0 / lines_of[w.as_str()] as f64).sum::<f64>(), at))
        .filter(|(score, _)| *score >= 1.0)
        .collect();
    best.sort_by(|a, b| b.0.total_cmp(&a.0));
    best.truncate(MATCHING_LINES);
    best.sort_by_key(|(_, at)| *at);
    best.into_iter().map(|(_, at)| clip(lines[at].0.trim(), MATCHING_LINE_CHARS)).collect()
}

/// The stub left in place of a cleared tool result. With `history` the
/// exact bytes stay citable in the session log (`call:<id>`), so the stub
/// points there instead of asking for a re-run that may not reproduce it.
fn mask_stub(id: &str, tool: &str, input: &serde_json::Value, content: &str, is_error: bool, history: bool, lines: &[String]) -> String {
    let file_tool = matches!(tool, "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit");
    let rerun = match (history, file_tool) {
        (false, true) => "Read the file again to see its current text".to_string(),
        (false, false) => "Run the call again (or Read the saved file) to see it".to_string(),
        (true, true) => format!("History(action=\"show\", id=\"call:{id}\") shows it once more, the file itself what it holds now"),
        (true, false) => format!("History(action=\"show\", id=\"call:{id}\") shows exactly what it returned; run it again only for the current state"),
    };
    let mut stub = format!(
        "{MASKED_PREFIX} {} {} {} chars over {} lines. You saw all of it when it came, and what you said or wrote from it stands. {rerun}.",
        call_brief(tool, input),
        if is_error { "failed with" } else { "returned" },
        crate::tools::thousands(content.chars().count()),
        crate::tools::thousands(content.lines().count()),
    );
    if let Some(path) = saved_output_path(content) {
        stub.push_str(&format!(" Full output: {path}"));
    }
    if !lines.is_empty() {
        stub.push_str(&format!(" The lines that hold what you wrote:\n{}\n", lines.join("\n")));
    }
    stub.push(']');
    stub
}

/// A background task's report while it still runs: it shows only output
/// new since the last check, so it cannot be produced again.
fn is_running_task_report(tool: &str, content: &str) -> bool {
    tool == "BashOutput" && content.lines().next().is_some_and(|l| l.starts_with("Task ") && l.contains(" [running "))
}

/// Observation masking: replace the bodies of tool results that stand
/// somewhere else too (see [`stands_elsewhere`]) in `messages[..keep_from]`
/// (everything older than the verbatim tail) with a short stub naming the
/// call, so the model can read it again. The next summary gets them whole
/// from the session log ([`uncleared`]). Calls, the model's own text and
/// small results stay. Returns how
/// many results were cleared and the characters freed.
pub fn mask_old_observations(messages: &mut [Message], keep_from: usize) -> (usize, usize) {
    mask_old_observations_with(messages, keep_from, false)
}

/// [`mask_old_observations`]; `history` says the session log keeps every
/// message, so stubs cite `call:<id>` for the exact output.
pub fn mask_old_observations_with(messages: &mut [Message], keep_from: usize, history: bool) -> (usize, usize) {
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
    let lines = matching_lines(messages, end);
    for message in messages[..end].iter_mut() {
        for block in message.content.iter_mut() {
            let Block::ToolResult { tool_use_id, content, is_error } = block else { continue };
            if content.chars().count() < MASK_MIN_CHARS || content.starts_with(MASKED_PREFIX) {
                continue;
            }
            let Some((tool, input)) = calls.get(tool_use_id.as_str()) else { continue };
            if !stands_elsewhere(tool, content) || is_running_task_report(tool, content) {
                continue;
            }
            let stub = mask_stub(tool_use_id, tool, input, content, *is_error, history, lines.get(tool_use_id.as_str()).map(Vec::as_slice).unwrap_or_default());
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

/// The cleared results in `messages`, whole again, by their call: `original`
/// has them from the session log. No summary has read them yet, as each
/// begins the history anew.
pub fn cleared_in(messages: &[Message], original: impl Fn(&str) -> Option<String>) -> HashMap<String, String> {
    messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| match b {
            Block::ToolResult { tool_use_id, content, .. } if content.starts_with(MASKED_PREFIX) => Some((tool_use_id.clone(), original(tool_use_id)?)),
            _ => None,
        })
        .collect()
}

/// `messages` with their cleared results put back.
pub fn uncleared(messages: &[Message], cleared: &HashMap<String, String>) -> Vec<Message> {
    let mut out = messages.to_vec();
    for block in out.iter_mut().flat_map(|m| m.content.iter_mut()) {
        if let Block::ToolResult { tool_use_id, content, .. } = block {
            if let Some(whole) = cleared.get(tool_use_id.as_str()).filter(|_| content.starts_with(MASKED_PREFIX)) {
                content.clone_from(whole);
            }
        }
    }
    out
}

/// The `cleared` results among `whole[..end]` for a summary request whose
/// history shows only their stubs, in at most `room` characters: cut only as
/// far as that asks for, the longest first. `None` when they do not fit.
pub fn cleared_section(whole: &[Message], end: usize, cleared: &HashMap<String, String>, room: usize) -> Option<String> {
    if cleared.is_empty() {
        return Some(String::new());
    }
    let used = matching_lines(whole, end);
    let only: Vec<Message> = whole[..end].iter().filter_map(|m| {
        let content: Vec<Block> = m.content.iter().filter(|b| matches!(b, Block::ToolUse { id, .. } | Block::ToolResult { tool_use_id: id, .. } if cleared.contains_key(id))).cloned().collect();
        (!content.is_empty()).then(|| Message { content, ..m.clone() })
    }).collect();
    let text = |each: usize| format!("These results were cleared from the conversation above to save room, and no summary has read them yet. Here they are once more, as data: what matters in them goes into yours.\n\n{}[End of the cleared results.]\n\n", crate::sessions::transcript_with(&only, each, &used));
    let fits = |each: usize| Some(text(each)).filter(|text| text.chars().count() <= room);
    let (mut least, mut most) = (600, cleared.values().map(|whole| whole.chars().count()).max().unwrap_or(0));
    if let Some(all) = fits(most.max(least)) {
        return Some(all);
    }
    let mut best = fits(least)?;
    while most > least + least / 20 {
        let each = (least + most) / 2;
        match fits(each) {
            Some(text) => (best, least) = (text, each),
            None => most = each,
        }
    }
    Some(best)
}

/// Where the verbatim tail starts when the last `keep` tool uses must stay
/// unmasked: the assistant message holding the `keep`-th newest call (0
/// when there are fewer calls, so nothing is masked).
pub fn keep_from_tool_uses(messages: &[Message], keep: usize) -> usize {
    if keep == 0 {
        return messages.len();
    }
    let mut seen = 0;
    for index in (0..messages.len()).rev() {
        seen += messages[index].content.iter().filter(|b| matches!(b, Block::ToolUse { .. })).count();
        if seen >= keep {
            return index;
        }
    }
    0
}

/// The fewest tokens a masking pass must free to be worth it: every pass
/// invalidates the prompt cache from the first changed message onward.
/// `max(5% of the window, min(4k, 10% of the window))` unless configured.
pub fn mask_min_free_tokens(context_window: usize, configured: Option<usize>) -> usize {
    configured.unwrap_or_else(|| (context_window * 5 / 100).max(4_000.min(context_window / 10)))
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
    (context_window.saturating_mul(4) / 10).clamp(4_000, 200_000)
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
        "{}\n\n[Meccha: output too large for context: showing lines 1–{} and {}–{} of {} ({} chars). The full output is saved to {}: Read(file_path=\"{}\", offset={}) shows the omitted lines, or Grep it]",
        shown.text,
        n(shown.head_lines),
        n(shown.tail_from + 1),
        n(shown.total_lines),
        n(shown.total_lines),
        n(total),
        meccha_sys::path::shown(&path),
        meccha_sys::path::shown(&path),
        shown.head_lines + 1
    );
    Some((preview, path))
}

/// `text` when it is at most `limit` characters, else a preview that names
/// the file all of it is in. For what does not go through the agent's own
/// step for results (events, notices): a tool never cuts its result itself.
pub fn kept_whole(session_dir: &Path, tool: &str, text: &str, limit: usize) -> String {
    match spill_tool_output(session_dir, tool, text, limit) {
        Some((preview, _)) => preview,
        None => crate::tools::truncate_text(text, limit),
    }
}

// ───────────────────────── cache-sharing compaction ─────────────────────────

/// How hard a summary request asks the model to compress. Tiers run in
/// order and the last one is deterministic, so compaction always ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// Preserve details (the normal summary).
    Detailed,
    /// Bullet points at about half the length.
    Bullets,
}

/// The largest summary worth keeping for `prefix_chars` of history: a
/// summary over half its input is not compressing anything. Larger windows
/// get more room so long runs keep more of what happened.
pub fn summary_char_budget(prefix_chars: usize) -> usize {
    (prefix_chars / 2).clamp(1_500, 120_000)
}

/// How long the reply with a summary may be: what the model thinks first
/// counts too, so it gets the room the request of `input` tokens leaves in
/// the window, not just what the summary itself needs.
pub fn summary_reply_tokens(window: usize, input: usize, most: u32) -> u32 {
    most.min(window.saturating_sub(input + 512).clamp(4_096, 16_384) as u32)
}

const SUMMARY_CUT: &str = "[summary cut to fit; the full history is in the session log]";

/// A summary whose reply ended at the output limit: without its half line,
/// and saying so. What came after it is missing, not undone.
pub fn cut_summary(text: &str) -> String {
    let whole = text.trim_end().rsplit_once('\n').map_or(text, |(whole, _)| whole);
    format!("{}\n{SUMMARY_CUT}", whole.trim_end())
}

/// The instruction appended (as the final user text) to the unchanged
/// history for a summary request that shares the prompt cache with normal
/// turns: same system prompt, same tools, same messages, plus this.
/// `cleared` is what of the history is no longer in it (see
/// [`cleared_section`]).
pub fn compaction_instruction(state_block: &str, tier: Tier, budget_chars: usize, rules: Option<&str>, cleared: &str) -> String {
    let words = (budget_chars / 6).max(150);
    let mut out = format!("{COMPACTION_OPEN}\nThe conversation above is about to be compacted. Do not continue the task and do not call any tools: write the handoff summary now.\n\n{cleared}{}\n\n{}", summarizer_system(), crate::shift::HANDOFF_RULES);
    if !state_block.trim().is_empty() {
        out.push_str("\n\nPersisted state to carry forward:\n");
        out.push_str(state_block.trim());
    }
    match tier {
        Tier::Detailed => out.push_str(&format!("\n\nLength: at most about {words} words.")),
        Tier::Bullets => out.push_str(&format!(
            "\n\nThe previous attempt was too long or empty. Use terse bullet points only, about half the length: at most {} words.",
            words / 2
        )),
    }
    if let Some(rules) = rules {
        out.push_str(&format!("\n\n{rules}\n"));
    }
    out.push_str("\nReply with the summary only, as plain Markdown.\n");
    out.push_str(COMPACTION_CLOSE);
    out
}

/// The flattened-transcript request text (the fallback when the history
/// itself cannot be sent, e.g. the server rejected it).
pub fn transcript_instruction(transcript: &str, tier: Tier, budget_chars: usize) -> String {
    let length = match tier {
        Tier::Detailed => format!("at most about {} words", (budget_chars / 6).max(150)),
        Tier::Bullets => format!("terse bullet points only, at most about {} words", (budget_chars / 12).max(80)),
    };
    format!("Summarize this conversation for continuity so the work can continue without the full transcript ({length}):\n\n{transcript}")
}

/// Whether a block is the compaction instruction (so the provider does not
/// read it as a new user prompt when deciding which thinking to replay).
pub fn is_compaction_instruction(text: &str) -> bool {
    text.starts_with(COMPACTION_OPEN)
}

/// Cut a summary that is still too long after the model tiers to
/// `budget_chars`, at a line boundary (the deterministic last tier).
pub fn clip_summary(text: &str, budget_chars: usize) -> String {
    if text.chars().count() <= budget_chars {
        return text.to_string();
    }
    let mut out = String::new();
    for line in text.lines() {
        if out.chars().count() + line.chars().count() + 1 > budget_chars.saturating_sub(80) {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    if out.trim().is_empty() {
        out = text.chars().take(budget_chars.saturating_sub(80)).collect();
        out.push('\n');
    }
    out.push_str(SUMMARY_CUT);
    out
}

/// Compactions that follow on each other, as one history line.
struct Span {
    first: String,
    last: String,
    session: String,
    from: String,
    to: String,
}

impl Span {
    fn read(line: &str) -> Option<Self> {
        let rest = line.strip_prefix("compactions ").or_else(|| line.strip_prefix("compaction "))?;
        let (numbers, rest) = rest.split_once(" covers h:")?;
        let (session, rest) = rest.split_once(':')?;
        let (from, rest) = rest.split_once('–')?;
        let (first, last) = numbers.split_once('–').unwrap_or((numbers, numbers));
        let to = rest.chars().take_while(char::is_ascii_digit).collect();
        Some(Self { first: first.into(), last: last.into(), session: session.into(), from: from.into(), to })
    }

    fn line(&self) -> String {
        let numbers = if self.first == self.last { format!("compaction {}", self.first) } else { format!("compactions {}–{}", self.first, self.last) };
        format!("{numbers} covers h:{}:{}–{}", self.session, self.from, self.to)
    }
}

/// The history lines with all but the newest as one: they follow on each
/// other, and the one names where they begin and end.
fn merged_history(lines: &[String]) -> Vec<String> {
    let (old, new) = lines.split_at(lines.len().saturating_sub(MAX_HISTORY_LINES));
    let mut spans: Vec<Span> = Vec::new();
    for span in old.iter().filter_map(|line| Span::read(line)) {
        match spans.last_mut() {
            Some(before) if before.session == span.session => (before.last, before.to) = (span.last, span.to),
            _ => spans.push(span),
        }
    }
    spans.iter().map(Span::line).chain(new.iter().cloned()).collect()
}

/// History lines carried by an earlier summary in `messages`.
pub fn history_lines(messages: &[Message]) -> Vec<String> {
    let Some(summary) = messages.iter().find(|m| is_summary(m)) else { return Vec::new() };
    let text = summary.text();
    let Some(list) = section(&text, HISTORY_HEADING) else { return Vec::new() };
    list.lines().filter_map(|l| l.strip_prefix("- ")).map(str::to_string).collect()
}

/// One history line: which log messages compaction `number` covers, and
/// the ones carrying failures and the user's words.
pub fn history_line(number: usize, session8: &str, covers: (u64, u64), failures: &[u64], user: &[u64]) -> String {
    let ids = |ns: &[u64]| -> String {
        let skip = ns.len().saturating_sub(12);
        ns.iter().skip(skip).map(|n| format!("h:{session8}:{n}")).collect::<Vec<_>>().join(", ")
    };
    let mut line = format!("compaction {number} covers h:{session8}:{}–{}", covers.0, covers.1);
    if !failures.is_empty() {
        line.push_str(&format!(" · failures {}", ids(failures)));
    }
    if !user.is_empty() {
        line.push_str(&format!(" · user messages {}", ids(user)));
    }
    line
}

// ───────────────────────────── rehydration ─────────────────────────────

/// What to put back after a compaction besides the files the summarized
/// part used.
pub struct Rehydrate<'a> {
    pub cwd: &'a Path,
    /// Total characters the block may use.
    pub budget_chars: usize,
    /// Of these, how many may be file contents: they can be read again.
    pub files_chars: usize,
    /// A skill's text by name, with where its files are.
    pub skill_body: &'a dyn Fn(&str) -> Option<String>,
    /// Instructions loaded on demand earlier (label, text).
    pub instructions: Vec<(String, String)>,
    /// A small code map seeded with the same files.
    pub code_map: Option<String>,
}

const REHYDRATE_FILES: usize = 5;
const REHYDRATE_FILE_CHARS: usize = 20_000;
const REHYDRATE_SKILL_CHARS: usize = 20_000;
const SKILL_BACK: &str = "### Skill ";
const SKILL_BEFORE: &str = " (invoked before the cut)";

fn tool_path(name: &str, input: &serde_json::Value) -> Option<String> {
    let key = match name {
        "Read" | "Edit" | "MultiEdit" | "Write" => "file_path",
        "NotebookEdit" => "notebook_path",
        _ => return None,
    };
    input.get(key).and_then(|v| v.as_str()).map(str::to_string).filter(|p| !p.trim().is_empty())
}

/// Files most recently read or edited in `messages`, newest first.
pub fn recent_files(messages: &[Message]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for message in messages.iter().rev() {
        for block in message.content.iter().rev() {
            if let Block::ToolUse { name, input, .. } = block {
                if let Some(path) = tool_path(name, input) {
                    if !out.contains(&path) {
                        out.push(path);
                    }
                }
            }
        }
    }
    out
}

/// Skills opened in `messages`, the last one first: by the model, by the
/// person, and those an earlier compaction put back.
pub(crate) fn skills_used(messages: &[Message]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |skill: &str| if !out.iter().any(|s| s == skill) { out.push(skill.to_string()) };
    for message in messages.iter().rev() {
        for block in message.content.iter().rev() {
            match block {
                Block::ToolUse { name, input, .. } if name == "Skill" => add(input["skill"].as_str().unwrap_or("").trim()),
                Block::Text { text } if text.starts_with(REHYDRATED_OPEN) => {
                    text.lines().filter_map(|l| l.strip_prefix(SKILL_BACK)?.strip_suffix(SKILL_BEFORE)).for_each(&mut add)
                }
                Block::Text { text } if message.role == "user" => crate::skill_text::opened_in(text).for_each(&mut add),
                _ => {}
            }
        }
    }
    out
}

/// The block re-attached once after a compaction: the skills the summarized
/// part used, the current text of up to five files it read or edited (not
/// already in the tail), instructions it loaded on demand, and a
/// small code map. `None` when there is nothing to put back.
pub fn rehydration(prefix: &[Message], tail: &[Message], r: &Rehydrate<'_>) -> Option<String> {
    let in_tail = recent_files(tail);
    let tail_skills = skills_used(tail);
    let tail_text: String = tail.iter().map(|m| serde_json::to_string(m).unwrap_or_default()).collect();
    let mut left = r.budget_chars;
    let mut parts: Vec<String> = Vec::new();
    // How the work is to be done comes before what it was done on.
    let mut unsaid = Vec::new();
    for skill in skills_used(prefix).into_iter().filter(|s| !tail_skills.contains(s)) {
        let Some(body) = (r.skill_body)(&skill) else { continue };
        if left < 400 {
            unsaid.push(skill);
            continue;
        }
        let body = clip(body.trim(), REHYDRATE_SKILL_CHARS.min(left.saturating_sub(200)));
        let part = format!("{SKILL_BACK}{skill}{SKILL_BEFORE}\n{body}\n");
        left = left.saturating_sub(part.len());
        parts.push(part);
    }
    if !unsaid.is_empty() {
        parts.push(format!("Also in use, and too long to come back here (the Skill tool opens them again): {}\n", unsaid.join(", ")));
    }
    let mut files_left = r.files_chars;
    for raw in recent_files(prefix).into_iter().filter(|p| !in_tail.contains(p)).take(REHYDRATE_FILES) {
        let room = left.min(files_left);
        if room < 1_000 {
            break;
        }
        let path = crate::config::resolve_user_path(&raw, r.cwd);
        let Ok(bytes) = std::fs::read(&path) else { continue };
        if bytes.len() > 4_000_000 || bytes.iter().take(4096).any(|b| *b == 0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let shown_path = crate::tools::fs_tools::rel_display(r.cwd, &path);
        let total = text.lines().count();
        let head = format!(
            "### File {shown_path} · file:{shown_path}@{} · {} lines, re-read now\n",
            crate::memory::content_hash(&bytes),
            crate::tools::thousands(total)
        );
        let cap = REHYDRATE_FILE_CHARS.min(room.saturating_sub(head.len() + 200));
        let mut body = String::new();
        let mut shown = 0;
        for (i, line) in text.lines().enumerate() {
            let row = format!("{:>6}\t{}\n", i + 1, line);
            if body.len() + row.len() > cap {
                break;
            }
            body.push_str(&row);
            shown += 1;
        }
        if shown == 0 {
            continue;
        }
        if shown < total {
            body.push_str(&format!(
                "[Meccha: showing lines 1–{shown} of {}; Read(file_path=\"{shown_path}\", offset={}) for the rest]\n",
                crate::tools::thousands(total),
                shown + 1
            ));
        }
        let part = format!("{head}{body}");
        left = left.saturating_sub(part.len());
        files_left = files_left.saturating_sub(part.len());
        parts.push(part);
    }
    for (label, text) in &r.instructions {
        if left < 200 || tail_text.contains(label.as_str()) {
            continue;
        }
        let body = clip(text.trim(), left.saturating_sub(label.len() + 20));
        let part = format!("### {label}\n{body}\n");
        left = left.saturating_sub(part.len());
        parts.push(part);
    }
    if let Some(map) = r.code_map.as_ref().filter(|m| !m.trim().is_empty() && m.len() + 40 < left) {
        parts.push(format!("### Code map (definitions most related to the files above)\n{}\n", map.trim()));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "{REHYDRATED_OPEN}\nRe-attached by the harness after compaction (read just now, not recalled): the skills, files and instructions the summarized part was using.\n\n{}{REHYDRATED_CLOSE}",
        parts.join("\n")
    ))
}

#[cfg(test)]
mod work_tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: serde_json::Value) -> Block {
        Block::ToolUse { id: id.into(), name: name.into(), input }
    }

    #[test]
    fn work_done_lists_calls_failures_and_recovery_ids_without_a_model() {
        let messages = vec![
            Message::user_text("fix the failing test"),
            Message::assistant_blocks(vec![call("c1", "Bash", json!({"command": "cargo test"})), call("c2", "Read", json!({"file_path": "src/a.rs"}))]),
            Message::user_blocks(vec![
                Block::ToolResult { tool_use_id: "c1".into(), content: "running 3 tests\nerror: test foo failed\nmore\n".into(), is_error: true },
                Block::ToolResult { tool_use_id: "c2".into(), content: "fn main() {}".into(), is_error: false },
            ]),
            Message::assistant_text("fixing it"),
        ];
        let block = work_done(&messages, 16).unwrap();
        assert!(block.contains("Bash(command=\"cargo test\") → failed: error: test foo failed · call:c1"), "{block}");
        assert!(block.contains("Read(file_path=\"src/a.rs\") → ok · call:c2"), "{block}");
        // Failures win when only one item fits.
        let one = work_done(&messages, 1).unwrap();
        assert!(one.contains("call:c1") && !one.contains("call:c2"), "{one}");
        assert!(work_done(&[Message::user_text("hi")], 16).is_none());
    }

    #[test]
    fn old_compactions_become_one_line_and_a_standing_wish_is_said_once() {
        let mut lines: Vec<String> = Vec::new();
        for i in 1..=40u64 {
            lines.push(history_line(i as usize, "abcd1234", (i * 10, i * 10 + 9), &[i * 10], &[]));
            lines = merged_history(&lines);
        }
        assert_eq!(lines.len(), MAX_HISTORY_LINES + 1, "{lines:?}");
        assert_eq!(lines[0], "compactions 1–32 covers h:abcd1234:10–329");
        assert_eq!(lines[8], "compaction 40 covers h:abcd1234:400–409 · failures h:abcd1234:400");
        let mut said = Said { requests: ["Write the book.", "(steering) Prices are  net.", "Prices are net. Ask Ida about the rest.", "Prices are net."].map(String::from).to_vec(), left_out: 0 };
        said.settle(&["Prices are net.".to_string()]);
        assert_eq!(said.requests, ["Write the book.", "Prices are net. Ask Ida about the rest.", "Prices are net."]);
    }

    #[test]
    fn notes_are_carried_through_compaction() {
        let notes = vec![(1, "parser state machine is in parse.rs:40".to_string()), (4, "do not touch generated tables".to_string())];
        let shown: Vec<_> = notes.iter().collect();
        let block = notes_section(&shown, Some("… 2 more notes".into())).unwrap();
        assert!(block.contains(NOTES_HEADING) && block.contains("- … 2 more notes\n- N1 parser state machine is in parse.rs:40"), "{block}");
        let summary = Message::from_meccha(format!("{SUMMARY_OPEN}\n{block}\n{SUMMARY_CLOSE}"));
        assert_eq!(notes_in(&[summary.clone()], &[]), notes);
        // Files put back behind them are none.
        let with_files = Message::from_meccha(format!("{SUMMARY_OPEN}\n{SUMMARY_CLOSE}\n\n{block}\n\n{REHYDRATED_OPEN}\n- a line of a file\n{REHYDRATED_CLOSE}"));
        assert_eq!(notes_in(&[with_files], &[]), notes);
        assert!(notes_section(&[], None).is_none());
        // What is not in view stands on disk; a conversation begun anew has
        // none of it.
        let kept = vec![(1, "parser state machine is in parse.rs:40".to_string()), (2, "out of view".to_string())];
        assert_eq!(notes_in(&[summary], &kept).iter().map(|(n, _)| *n).collect::<Vec<_>>(), [1, 2, 4]);
        assert!(notes_in(&[Message::user_text("hi")], &kept).is_empty());
        // The model says which are settled, and what stays of them.
        let (summary, settled) = settled_notes("## Goal\nShip it.\n- `notes settled: N4, N9`\n- Notes settled: N1 -> parse.rs holds  the parser\n\n## Next steps\n- Go on.");
        assert_eq!(summary, "## Goal\nShip it.\n\n## Next steps\n- Go on.");
        let three = [notes, vec![(5, "the third".to_string())]].concat();
        assert_eq!(settle_notes(three.clone(), &settled), [(5, "the third".to_string()), (6, "parse.rs holds the parser".to_string())]);
        assert_eq!(settle_notes(three.clone(), &[(vec![7], "nobody's".into())]), three);
        // Many files of one folder are one line.
        let files: Vec<String> = (0..90).map(|i| format!("notes/{i}.md")).chain(["src/a.rs".into(), "b.md".into()]).collect();
        assert_eq!(folded_files(&files, 200), ["notes/ · 90 files", "src/a.rs", "b.md"]);
        assert_eq!(folded_files(&files, 2_000), files);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Before the files, with its folder, and again after a second time.
    #[test]
    fn an_opened_skill_comes_back_first_each_time() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "the file").unwrap();
        let used = |name: &str, input: serde_json::Value| Message::assistant_blocks(vec![Block::ToolUse { id: "t".into(), name: name.into(), input }]);
        let back = |prefix: &[Message], tail: &[Message]| rehydration(prefix, tail, &Rehydrate {
            cwd: dir.path(),
            budget_chars: 30_000,
            files_chars: 30_000,
            skill_body: &|name| (name != "gone").then(|| format!("Base directory: /packs/{name}\n\nDo {name}.")),
            instructions: vec![],
            code_map: None,
        });
        let first = back(&[used("Skill", json!({"skill": "mesh"})), used("Skill", json!({"skill": "gone"})), used("Read", json!({"file_path": "a.txt"})), Message::user_text("<skill_content name=\"cut\">\nBase directory: /packs/cut\n\nDo cut.\n</skill_content>")], &[]).unwrap();
        let at = |text: &str, what: &str| text.find(what).unwrap_or_else(|| panic!("{what}: {text}"));
        assert!(at(&first, "/packs/cut\n\nDo cut.") < at(&first, "/packs/mesh\n\nDo mesh.") && at(&first, "Do mesh.") < at(&first, "### File a.txt"), "{first}");
        let second = back(&[Message::user_text(first.clone())], &[]).unwrap();
        assert!(second.contains("Do mesh.") && second.contains("Do cut."), "{second}");
        assert_eq!(back(&[Message::user_text(first.clone())], &[Message::user_text(first)]), None, "still there");
    }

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

    /// Many rounds of compaction, as the agent does them.
    fn squeeze(messages: Vec<Message>, budget: usize, rounds: usize) -> String {
        let mut messages = messages;
        for round in 1..=rounds {
            let mut said = Said::in_messages(&messages);
            said.fit(budget);
            messages = vec![summary_message_with(round, &said, "", &[], &[], "Work is under way."), Message::from_person(format!("go on with part {round}"), format!("go on with part {round}"))];
        }
        messages[0].text()
    }

    fn typed(text: &str) -> Message {
        Message::from_person(text, text)
    }

    #[test]
    fn a_rule_survives_many_compactions_wherever_it_was_said() {
        let filler = |i: usize| typed(&format!("Please also look at chapter {i} and tell me whether the tone of {} fits.", ["the opening", "the talk by the river", "the letter", "the last scene"][i % 4]));
        let mut messages: Vec<Message> = (0..44).map(filler).collect();
        messages[7] = typed("By the way, prices are always net, and zebra.txt stays as it is.");
        messages[20] = typed("<h1>Shop</h1>\nThis heading must stay purple.");
        let mut paste = "a line of the pasted log that says nothing much\n".repeat(600);
        paste.push_str("And never write to the archive folder.");
        messages[30] = typed(&paste);
        let kept = squeeze(messages, 8_000, 12);
        for rule in ["prices are always net, and zebra.txt stays as it is", "This heading must stay purple", "never write to the archive folder"] {
            assert!(kept.contains(rule), "{rule}: {kept}");
        }
        assert!(kept.len() < 10_000, "{}", kept.len());
    }

    #[test]
    fn the_words_typed_stay_beside_the_polished_reading() {
        let (typed, precise) = ("mak bakery page!! hours too, NO popups", "Build a bakery page with opening hours.");
        let mut asked = Message::from_person(typed, typed);
        asked.content.push(Block::Text { text: crate::polish::reading_block(precise) });
        // As logs up to 0.15 have it.
        let mut old = Message::user_text(precise);
        old.content.push(Block::Text { text: format!("<original_message>\n{typed}\n</original_message>\nThe message above was rewritten.") });
        for asked in [asked, old] {
            assert_eq!(asked.prompt_shown().as_deref(), Some(typed));
            let kept = squeeze(vec![asked, Message::assistant_text("done")], 8_000, 5);
            assert!(kept.contains(&format!("{typed}\n  {READ_AS}{precise}")), "{kept}");
        }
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
        let t = transcript(&history, history.len(), 100_000);
        assert!(t.contains("Summary body 12") && !t.contains("Port the parser"), "{t}");
    }

    #[test]
    fn fallback_summary_carries_the_previous_one_and_recent_notes() {
        let prefix = vec![
            summary_message(3, &["task".into()], &[], "Found the bug in lexer.rs:120."),
            Message::assistant_text("Fixed lexer; next: run the fuzz suite."),
        ];
        let text = fallback_summary(&prefix, "HTTP 400", 4_000);
        assert!(text.contains("HTTP 400"));
        assert!(text.contains("lexer.rs:120"));
        assert!(text.contains("next: run the fuzz suite"));
        // Ten in a row are no longer than one, and lose neither the last one
        // a model wrote nor what was said last.
        let mut body = text;
        for i in 0..10 {
            let prefix = vec![summary_message(4 + i, &["task".into()], &[], &body), Message::assistant_text(format!("Round {i} {}", "is over. ".repeat(100)))];
            body = fallback_summary(&prefix, "HTTP 400", 4_000);
            assert!(body.len() < 4_400 && body.contains("lexer.rs:120") && body.contains(&format!("Round {i} ")), "{body}");
            assert_eq!(body.matches(WITHOUT_MODEL).count(), 1, "{body}");
        }
        assert!(says_next_to_nothing("OK.", &[summary_message(1, &[], &[], &body)]));
        assert!(!says_next_to_nothing("OK.", &[summary_message(1, &[], &[], "All is well.")]) && !says_next_to_nothing("OK.", &[]));
    }

    #[test]
    fn what_was_found_is_noted_once_and_a_change_is_news() {
        let mut notes = vec![(4, "the key hangs behind the map".to_string())];
        let learn = |notes: &mut Vec<(usize, String)>, line: &str| add_learned(notes, 4, &[line.to_string()], "");
        for line in ["The gauge answers on port 47113", "the gauge answers on port 47113, seen", "None.", "The gauge answers on port 47200", "The gauge does not answer on port 47200", "The key hangs behind the map."] {
            learn(&mut notes, line);
        }
        let texts: Vec<String> = notes.iter().map(|(n, text)| format!("N{n} {text}")).collect();
        assert_eq!(texts, ["N4 the key hangs behind the map", "N5 The gauge answers on port 47113", "N6 The gauge answers on port 47200", "N7 The gauge does not answer on port 47200"]);
    }

    #[test]
    fn an_answer_keeps_its_question() {
        let messages = [typed("Draw the map."), Message::assistant_text("It is begun.\n\nShall the islands go in?\nI can do either."), typed("Yes, those too."), Message::assistant_text("Done."), typed("Thanks.")];
        let said = user_requests(&messages);
        assert_eq!(said, ["Draw the map.", "Yes, those too.\n(answering) Shall the islands go in?", "Thanks."]);
        // The same after the next one, and a wish kept elsewhere goes.
        let mut all = Said { requests: said.clone(), left_out: 0 };
        let next = summary_message(1, &said, &[], "x");
        assert_eq!(user_requests(&[next]), said);
        all.settle(&["Yes, those too.".into()]);
        assert_eq!(all.requests, ["Draw the map.", "Thanks."]);
    }

    #[test]
    fn huge_outputs_spill_to_a_file_with_a_preview() {
        let dir = tempfile::tempdir().unwrap();
        let output: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let (preview, path) = spill_tool_output(dir.path(), "mcp__db__query", &output, 8_000).unwrap();
        assert!(preview.chars().count() < 9_000);
        assert!(preview.starts_with("line 0\n"));
        assert!(preview.contains("\nline 19999\n\n[Meccha: output too large for context: showing lines 1–"), "{preview}");
        // The footer names the omitted range and the exact offset to read next.
        let head = preview.lines().take_while(|l| l.starts_with("line ")).count();
        assert!(preview.contains(&format!("[… lines {}–", crate::tools::thousands(head + 1))), "{preview}");
        assert!(preview.contains(&format!("offset={})", head + 1)), "{preview}");
        assert!(preview.contains(&meccha_sys::path::shown(&path)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), output);
        assert!(spill_tool_output(dir.path(), "Bash", "small", 8_000).is_none());
        assert_eq!(inline_output_limit(8_000), 4_000);
        assert_eq!(inline_output_limit(524_288), 200_000);
        assert_eq!(summary_char_budget(1_600_000), 120_000);
        assert_eq!(summary_char_budget(40_000), 20_000);
    }

    #[test]
    fn a_cleared_output_keeps_the_lines_that_were_used() {
        let filler: String = (0..60).map(|n| format!("{n}\tThe baker met the river by the mill on day {}.\n", n * 3)).collect();
        let letter = format!("{filler}60\tI must confess: the ring was hidden in the cellar.\n{filler}");
        let mut messages = vec![
            Message::assistant_blocks(vec![Block::ToolUse { id: "r".into(), name: "Read".into(), input: json!({"file_path": "/w/letter.txt"}) }]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: "r".into(), content: letter.clone(), is_error: false }]),
            Message::assistant_blocks(vec![Block::ToolUse { id: "w".into(), name: "Write".into(), input: json!({"file_path": "/w/found.md", "content": "- letter: M. hid the ring in the cellar\n"}) }]),
            Message::user_text("go on"),
        ];
        let copy = crate::sessions::transcript_for_summary(&messages);
        assert!(copy.contains("ring was hidden in the cellar") && copy.contains("left out of this copy only"), "{copy}");
        assert!(copy.contains("Tool result (r of Read(file_path=\"/w/letter.txt\"), error=false): 0\tThe baker"), "a result names its file: {copy}");
        assert_eq!(mask_old_observations(&mut messages, 3).0, 1);
        let Block::ToolResult { content, .. } = &messages[1].content[0] else { panic!() };
        assert!(content.contains("that hold what you wrote:\n60\tI must confess: the ring was hidden in the cellar.\n") && content.len() < 600, "{content}");
        // What stays after the part that is summed up tells what mattered in
        // it, and with room for it a result is not cut at all.
        let long = vec![messages[0].clone(), Message::user_blocks(vec![Block::ToolResult { tool_use_id: "r".into(), content: format!("{}{letter}", filler.repeat(3)), is_error: false }]), messages[2].clone()];
        assert!(transcript(&long, 2, 9_000).contains("but for these lines") && transcript(&long, 2, 9_000).contains("ring was hidden in the cellar"));
        let short = [long[0].clone(), Message::user_blocks(vec![Block::ToolResult { tool_use_id: "r".into(), content: letter[..5_000].into(), is_error: false }])];
        assert!(transcript(&short, 2, 20_000).contains(letter[..5_000].trim_end()));
        // Nothing was written from it: nothing is claimed.
        assert!(lines_with(&letter, &words_of("on to the next one").into_iter().collect()).is_empty());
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
            "[Meccha: output cleared to save context: Read(file_path=\"/w/src/main.rs\", offset=1) returned 1,600 chars over 400 lines. You saw all of it when it came, and what you said or wrote from it stands. Read the file again to see its current text.]"
        );
        assert!(text(4).starts_with("[Meccha: output cleared to save context: Bash(command=\"cargo test --lib\") failed with"), "{}", text(4));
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
