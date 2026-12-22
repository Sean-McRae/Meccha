//! Pure transcript-grammar line builders for the full-screen viewer.
//!
//! Everything here turns data (messages, subagent traces) into styled lines at
//! a given width. Nothing touches the terminal, so it is all unit-testable.

use crate::provider::{Block, Message};
use crate::theme::{self, glyph};
use crate::tools::SubagentRecord;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

// ── Session model ───────────────────────────────────────────────────────────

/// One tool call with its (eventual) result.
#[derive(Clone, Debug, Default)]
pub struct ToolCall {
    pub name: String,
    pub input: Value,
    /// Short target recorded by a trace when the full input is unknown.
    pub target_hint: String,
    pub result: Option<String>,
    pub is_error: bool,
    /// Subagent spawned by this call (`Agent` tool), when known.
    pub subagent_id: Option<String>,
    /// A `Write` that created its file (headed `Create`, as in scrollback).
    pub creates: bool,
}

/// Mark `Write` calls that created their file: Write refuses to overwrite a
/// file the session has not read, so a successful Write to a path no earlier
/// call touched made a new file.
pub fn mark_creates(events: &mut [Event]) {
    let mut seen: HashSet<String> = HashSet::new();
    for event in events.iter_mut() {
        let Event::Tool(call) = event else { continue };
        if !matches!(call.name.as_str(), "Read" | "Write" | "Edit" | "MultiEdit") {
            continue;
        }
        let Some(path) = str_field(&call.input, &["file_path"]) else { continue };
        let ok = call.result.is_some() && !call.is_error;
        // Newer Write results say so outright; older logs need the inference.
        let said = call.result.as_deref().map(|r| r.starts_with("Created ")).unwrap_or(false);
        let overwrote = call.result.as_deref().map(|r| r.starts_with("Overwrote ")).unwrap_or(false);
        if call.name == "Write" && ok && (said || (!overwrote && !seen.contains(path))) {
            call.creates = true;
        }
        if ok {
            seen.insert(path.to_string());
        }
    }
}

/// A block of a session, in order.
#[derive(Clone, Debug)]
pub enum Event {
    /// A user turn typed by a person (or the prompt given to a subagent),
    /// including messages steered in while a turn ran.
    User(String),
    /// Context injected into the user role (reminders, hook context, review
    /// findings, the compaction summary): `<tag>body</tag>`.
    Meta(String),
    Thinking(String),
    /// Assistant prose (markdown).
    Text(String),
    Tool(ToolCall),
    Notice(String),
    /// A labelled report (the final answer of a subagent), markdown.
    Report(String),
    /// The conversation was compacted here; the summary follows.
    Compacted,
}

/// Tag name of injected context: `<auto_verify>` → `auto_verify`.
fn meta_tag(text: &str) -> Option<&str> {
    let rest = text.trim_start().strip_prefix('<')?;
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))?;
    let tag = &rest[..end];
    let next = rest[end..].chars().next()?;
    (!tag.is_empty() && rest.starts_with(|c: char| c.is_ascii_alphabetic()) && matches!(next, '>' | ' ' | '/'))
        .then_some(tag)
}

fn is_meta_text(text: &str) -> bool {
    meta_tag(text).is_some()
}

/// Split injected context into its tag and inner text.
pub fn split_meta(text: &str) -> (String, String) {
    let trimmed = text.trim();
    let Some(tag) = meta_tag(trimmed) else { return (String::new(), trimmed.to_string()) };
    let open_end = trimmed.find('>').map(|i| i + 1).unwrap_or(trimmed.len());
    let open = &trimmed[..open_end];
    let mut body = &trimmed[open_end..];
    let close = format!("</{tag}>");
    if let Some(pos) = body.rfind(&close) {
        body = &body[..pos];
    }
    // `<skill_content name="x">` keeps its name.
    let name = open
        .split_once("name=\"")
        .and_then(|(_, rest)| rest.split('"').next())
        .unwrap_or("");
    let tag = if name.is_empty() { tag.to_string() } else { format!("{tag}:{name}") };
    (tag, body.trim().to_string())
}

/// Human label for an injected-context tag.
pub fn meta_label(tag: &str) -> String {
    let (base, name) = tag.split_once(':').unwrap_or((tag, ""));
    let label = match base {
        "auto_verify" => "Auto-review findings",
        "stop_hook_feedback" => "Stop hook feedback",
        "conversation_summary" => "Conversation summary",
        "hook_context" | "post_tool_batch" => "Hook context",
        "system-reminder" | "system_reminder" => "System reminder",
        "mission_continuation" => "Mission continues",
        "mission_audit" => "Mission audit findings",
        "skill_content" => "Skill",
        "" => "Context",
        other => {
            let words = other.replace(['_', '-'], " ");
            let mut chars = words.chars();
            return match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => "Context".to_string(),
            };
        }
    };
    if name.is_empty() { label.to_string() } else { format!("{label} · {name}") }
}

/// Instructions addressed to the model at the start of some injected blocks;
/// the viewer shows only the findings.
pub fn strip_preamble(tag: &str, body: &str) -> String {
    let skip = matches!(tag, "auto_verify" | "conversation_summary");
    if tag == "stop_hook_feedback" {
        let body = body.trim_start_matches("Stop hook feedback:").trim();
        return body.strip_suffix("Address this before finishing.").unwrap_or(body).trim().to_string();
    }
    match body.split_once("\n\n") {
        Some((_, rest)) if skip && !rest.trim().is_empty() => rest.trim().to_string(),
        _ => body.to_string(),
    }
}

/// The acknowledgement Meccha adds after a compaction summary.
const SUMMARY_ACK: &str = "Understood. I will continue from this summary.";

/// Pull `[agent_id: X]` out of an Agent tool result.
pub fn agent_id_in(result: &str) -> Option<String> {
    let start = result.rfind("[agent_id: ")? + "[agent_id: ".len();
    let rest = &result[start..];
    let end = rest.find(']')?;
    let id = rest[..end].trim();
    (!id.is_empty()).then(|| id.to_string())
}

/// Strip the `[agent_id: …]` resume hint from an Agent result for display.
fn strip_agent_hint(result: &str) -> &str {
    match result.rfind("\n\n[agent_id: ") {
        Some(pos) => &result[..pos],
        None => result.trim_end(),
    }
}

/// Turns messages into events, pairing tool results with their calls.
#[derive(Default)]
struct EventBuilder {
    events: Vec<Event>,
    tool_index: std::collections::HashMap<String, usize>,
}

/// Harness follow-ups that continue a turn without the user (review
/// findings, Stop hook feedback). Sessions saved before they were tagged
/// hold them as plain text; this gives them their tag back.
fn untagged_followup(text: &str) -> Option<String> {
    let t = text.trim_start();
    let tag = if t.starts_with("Auto-review findings") {
        "auto_verify"
    } else if t.starts_with("Stop hook feedback") {
        "stop_hook_feedback"
    } else if t.starts_with("Your final response did not match") {
        "output_schema_retry"
    } else if t.starts_with("Repeated tool call") {
        "repeat_warning"
    } else {
        return None;
    };
    Some(format!("<{tag}>\n{}\n</{tag}>", t.trim_end()))
}

/// Injected follow-ups worth a line in the transcript: they explain why
/// the assistant keeps working after its answer.
const FOLLOWUP_TAGS: &[&str] = &["auto_verify", "stop_hook_feedback"];

/// A turn follow-up as a collapsed system note (`· Auto-review findings`
/// and its first finding or the expand hint), or `None` for other text.
/// Live and replayed transcripts both use it.
pub fn followup_note(text: &str, ctx: &RenderCtx) -> Option<Vec<String>> {
    let tagged = if is_meta_text(text) { text.to_string() } else { untagged_followup(text)? };
    let (tag, _) = split_meta(&tagged);
    if !FOLLOWUP_TAGS.contains(&tag.as_str()) {
        return None;
    }
    // Scrollback cannot expand in place; the transcript (ctrl+o) can.
    Some(meta_block(&tagged, true, ctx).0.into_iter().map(|row| row.replace("(enter to expand)", "(ctrl+o to expand)")).collect())
}

impl EventBuilder {
    fn user_text(&mut self, text: &str) {
        if let Some(tagged) = untagged_followup(text) {
            self.events.push(Event::Meta(tagged));
            return;
        }
        if is_meta_text(text) {
            let (tag, body) = split_meta(text);
            if tag == "steer" {
                if !body.is_empty() {
                    self.events.push(Event::User(body));
                }
            } else {
                self.events.push(Event::Meta(text.to_string()));
            }
            return;
        }
        // Hook context rides along after the prompt it belongs to.
        match ["\n\n<hook_context>", "\n\n<session_resumed>"].iter().filter_map(|tag| text.find(tag)).min() {
            Some(pos) => {
                self.events.push(Event::User(text[..pos].to_string()));
                self.events.push(Event::Meta(text[pos..].trim().to_string()));
            }
            None => self.events.push(Event::User(text.to_string())),
        }
    }

    fn message(&mut self, message: &Message) {
        let assistant = message.role == "assistant";
        for block in &message.content {
            match block {
                Block::Text { text } => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    if !assistant {
                        self.user_text(text);
                        continue;
                    }
                    let after_summary = matches!(
                        self.events.last(),
                        Some(Event::Meta(m)) if split_meta(m).0 == "conversation_summary"
                    );
                    if !(after_summary && text.trim() == SUMMARY_ACK) {
                        self.events.push(Event::Text(text.clone()));
                    }
                }
                Block::Thinking { thinking, .. } => {
                    if !thinking.trim().is_empty() {
                        self.events.push(Event::Thinking(thinking.clone()));
                    }
                }
                Block::ToolUse { id, name, input } => {
                    self.tool_index.insert(id.clone(), self.events.len());
                    self.events.push(Event::Tool(ToolCall {
                        name: name.clone(),
                        input: input.clone(),
                        ..ToolCall::default()
                    }));
                }
                Block::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    if let Some(Event::Tool(call)) =
                        self.tool_index.get(tool_use_id).and_then(|i| self.events.get_mut(*i))
                    {
                        if call.name == "Agent" {
                            call.subagent_id = agent_id_in(content);
                        }
                        call.result = Some(content.clone());
                        call.is_error = *is_error;
                    }
                }
                // The tool's result already names the image it showed.
                Block::Image { .. } => {}
            }
        }
    }
}

/// Convert stored messages into ordered session events.
pub fn events_from_messages(messages: &[Message]) -> Vec<Event> {
    let mut builder = EventBuilder::default();
    for message in messages {
        builder.message(message);
    }
    mark_creates(&mut builder.events);
    builder.events
}

fn starts_with_summary(messages: &[Message]) -> bool {
    messages.first().map(|m| {
        m.role == "user"
            && m.content.iter().any(|b| matches!(b, Block::Text { text } if split_meta(text).0 == "conversation_summary"))
    }) == Some(true)
}

/// Messages of a session log (`<id>.jsonl`) split at each compaction: every
/// segment is what the conversation held right before the next compaction.
pub fn log_segments(log: &str) -> Vec<Vec<Message>> {
    let mut segments = vec![Vec::new()];
    for line in log.lines() {
        let Ok(record) = serde_json::from_str::<crate::sessions::SessionRecord>(line.trim()) else { continue };
        match record {
            crate::sessions::SessionRecord::Message { message, .. } => segments.last_mut().unwrap().push(message),
            crate::sessions::SessionRecord::Snapshot { messages } => segments.push(messages),
            _ => {}
        }
    }
    segments
}

fn same_message(a: &Message, b: &Message) -> bool {
    serde_json::to_value(a).ok() == serde_json::to_value(b).ok()
}

/// Indexes of `segment` (which starts with a summary) that repeat the end of
/// `previous`: the messages a compaction kept verbatim. The summary may be
/// followed by an acknowledgement before them.
fn preserved_after_summary(previous: &[Message], segment: &[Message]) -> std::ops::Range<usize> {
    for start in [1usize, 2] {
        let rest = segment.get(start..).unwrap_or(&[]);
        let longest = (1..=rest.len().min(previous.len()))
            .rev()
            .find(|&k| rest[..k].iter().zip(&previous[previous.len() - k..]).all(|(a, b)| same_message(a, b)));
        if let Some(k) = longest {
            return start..start + k;
        }
    }
    0..0
}

/// Events for the whole main session. After a compaction the live history
/// starts with a summary; the turns before it are recovered from the
/// append-only session log, with a divider where each compaction happened.
pub fn session_events(current: &[Message], log: Option<&str>) -> Vec<Event> {
    if !starts_with_summary(current) {
        return events_from_messages(current);
    }
    let mut segments = log.map(log_segments).unwrap_or_default();
    // The last segment is the live history; `current` is authoritative.
    segments.pop();
    let mut builder = EventBuilder::default();
    let mut previous: &[Message] = &[];
    for segment in segments.iter().map(Vec::as_slice).chain(std::iter::once(current)) {
        let mut preserved = 0..0;
        if starts_with_summary(segment) {
            builder.events.push(Event::Compacted);
            // Recent messages (or the pending request) kept verbatim after
            // the summary were already shown before the divider.
            preserved = preserved_after_summary(previous, segment);
        }
        for (i, message) in segment.iter().enumerate() {
            if preserved.contains(&i) {
                continue;
            }
            builder.message(message);
        }
        previous = segment;
    }
    mark_creates(&mut builder.events);
    builder.events
}

/// Link `Agent` calls that carry no `[agent_id: …]` (interrupted or failed
/// before reporting) to their subagent record by matching the prompt.
pub fn link_subagents(events: &mut [Event], records: &[SubagentRecord]) {
    let mut used: HashSet<String> = events
        .iter()
        .filter_map(|e| match e {
            Event::Tool(call) => call.subagent_id.clone(),
            _ => None,
        })
        .collect();
    for event in events.iter_mut() {
        let Event::Tool(call) = event else { continue };
        if call.name != "Agent" || call.subagent_id.is_some() {
            continue;
        }
        let prompt = str_field(&call.input, &["prompt"]).unwrap_or("").trim();
        let description = str_field(&call.input, &["description"]).unwrap_or("").trim();
        let found = records.iter().find(|r| {
            !used.contains(&r.id)
                && ((!prompt.is_empty() && r.prompt.trim() == prompt)
                    || (r.prompt.is_empty() && !description.is_empty() && r.description.trim() == description))
        });
        if let Some(record) = found {
            used.insert(record.id.clone());
            call.subagent_id = Some(record.id.clone());
        }
    }
}

/// Convert a live subagent trace into session events (used while a saved
/// `messages.json` is not available).
pub fn events_from_trace(record: &SubagentRecord) -> Vec<Event> {
    let mut events = Vec::new();
    if !record.prompt.trim().is_empty() {
        events.push(Event::User(record.prompt.clone()));
    }
    let has_thinking_entries = record.entries.iter().any(|e| e.kind == "thinking");
    if !has_thinking_entries && !record.thinking.trim().is_empty() {
        events.push(Event::Thinking(record.thinking.clone()));
    }
    let mut open: Vec<usize> = Vec::new();
    for entry in &record.entries {
        match entry.kind.as_str() {
            "thinking" if !entry.text.trim().is_empty() => {
                events.push(Event::Thinking(entry.text.clone()))
            }
            "text" if !entry.text.trim().is_empty() => events.push(Event::Text(entry.text.clone())),
            "tool" => {
                open.push(events.len());
                events.push(Event::Tool(ToolCall {
                    name: entry.name.clone().unwrap_or_else(|| "Tool".to_string()),
                    input: entry.input.clone().unwrap_or(Value::Null),
                    target_hint: entry.text.clone(),
                    ..ToolCall::default()
                }));
            }
            "tool_result" => {
                // Results arrive in completion order; match the oldest open call
                // with the same name.
                let name = entry.name.as_deref().unwrap_or("");
                let pos = open.iter().position(|i| {
                    matches!(&events[*i], Event::Tool(call) if call.name == name)
                });
                if let Some(pos) = pos {
                    let index = open.remove(pos);
                    if let Event::Tool(call) = &mut events[index] {
                        if call.name == "Agent" {
                            call.subagent_id = agent_id_in(&entry.text);
                        }
                        call.result = Some(entry.text.clone());
                        call.is_error = entry.is_error;
                    }
                }
            }
            "notice" => events.push(Event::Notice(entry.text.clone())),
            _ => {}
        }
    }
    events
}

/// Events for a subagent's session: the saved full conversation when it has
/// one, otherwise the live trace. Labels the final answer as the report.
pub fn subagent_events(record: &SubagentRecord) -> Vec<Event> {
    let saved = (!record.session_dir.is_empty() && record.status != "running")
        .then(|| Path::new(&record.session_dir).join("messages.json"))
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Vec<Message>>(&text).ok())
        .filter(|messages| !messages.is_empty());
    let mut events = match saved {
        Some(messages) => events_from_messages(&messages),
        None => events_from_trace(record),
    };
    mark_creates(&mut events);
    if record.prompt.trim().is_empty() {
        // Old records: the first user message of a saved session is the prompt.
    } else if !matches!(events.first(), Some(Event::User(_))) {
        events.insert(0, Event::User(record.prompt.clone()));
    }
    let report = record.report.trim();
    if !report.is_empty() {
        let last_text = events.iter().rposition(|e| matches!(e, Event::Text(_)));
        match last_text {
            Some(i) if matches!(&events[i], Event::Text(t) if t.trim() == report) => {
                if let Event::Text(t) = &events[i] {
                    events[i] = Event::Report(t.clone());
                }
            }
            _ if record.status == "error" => events.push(Event::Notice(report.to_string())),
            _ => events.push(Event::Report(report.to_string())),
        }
    }
    events
}

// ── Text primitives ─────────────────────────────────────────────────────────

/// Remove ANSI CSI escape sequences.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() || next == '~' {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// Make arbitrary tool output safe to paint: drop control characters (other
/// than tabs, which become spaces) and any escape sequences it carries.
pub fn sanitize(text: &str) -> String {
    let stripped = strip_ansi(text);
    let mut out = String::with_capacity(stripped.len());
    for ch in stripped.chars() {
        match ch {
            '\t' => out.push_str("    "),
            '\n' => out.push('\n'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Wrap text that may contain SGR styling to `width` columns. Explicit newlines
/// are kept; words wrap at spaces and long tokens hard-break. Styling active at
/// a break is closed at the end of the line and reopened on the next, so every
/// returned line is self-contained.
pub fn wrap_styled(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        // Split into visible chars plus the escapes that precede each char.
        let mut chars: Vec<char> = Vec::new();
        let mut escapes: Vec<Vec<String>> = vec![Vec::new()];
        let mut it = raw.chars().peekable();
        while let Some(ch) = it.next() {
            if ch == '\x1b' && it.peek() == Some(&'[') {
                let mut seq = String::from("\x1b");
                seq.push(it.next().unwrap());
                for next in it.by_ref() {
                    seq.push(next);
                    if next.is_ascii_alphabetic() || next == '~' {
                        break;
                    }
                }
                escapes.last_mut().unwrap().push(seq);
                continue;
            }
            if ch == '\r' {
                continue;
            }
            chars.push(ch);
            escapes.push(Vec::new());
        }
        let ranges = break_ranges(&chars, width);
        let mut active: Vec<String> = Vec::new();
        let mut cursor = 0usize;
        let apply = |active: &mut Vec<String>, seq: &str| {
            if seq == "\x1b[0m" || seq == "\x1b[m" {
                active.clear();
            } else {
                active.push(seq.to_string());
            }
        };
        for (start, end) in ranges {
            // Replay escapes for skipped characters (spaces dropped at breaks).
            while cursor < start {
                for seq in &escapes[cursor] {
                    apply(&mut active, seq);
                }
                cursor += 1;
            }
            let mut line: String = active.concat();
            for i in start..end {
                for seq in &escapes[i] {
                    apply(&mut active, seq);
                    line.push_str(seq);
                }
                line.push(chars[i]);
            }
            cursor = end;
            // Trailing escapes that close the styling belong to this line.
            if end == chars.len() {
                for seq in &escapes[end] {
                    apply(&mut active, seq);
                    line.push_str(seq);
                }
                cursor = end + 1;
            }
            if !active.is_empty() {
                line.push_str("\x1b[0m");
            }
            out.push(line);
        }
    }
    out
}

/// Greedy word-wrap break points over visible characters: `(start, end)` char
/// ranges. Leading indentation of the first segment is kept; spaces at breaks
/// are dropped.
fn break_ranges(chars: &[char], width: usize) -> Vec<(usize, usize)> {
    let n = chars.len();
    let mut ranges = Vec::new();
    if n == 0 {
        ranges.push((0, 0));
        return ranges;
    }
    let mut i = 0usize;
    let mut first = true;
    while i < n {
        if !first {
            while i < n && chars[i] == ' ' {
                i += 1;
            }
            if i >= n {
                break;
            }
        }
        first = false;
        let mut col = 0usize;
        let mut j = i;
        let mut last_space: Option<usize> = None;
        while j < n {
            let w = theme::char_width(chars[j]);
            if col + w > width {
                break;
            }
            if chars[j] == ' ' {
                last_space = Some(j);
            }
            col += w;
            j += 1;
        }
        if j >= n {
            ranges.push((i, n));
            break;
        }
        if chars[j] == ' ' {
            ranges.push((i, trim_end(chars, i, j)));
            i = j;
        } else if let Some(space) = last_space.filter(|s| *s > i && chars[i..*s].iter().any(|c| *c != ' ')) {
            ranges.push((i, trim_end(chars, i, space)));
            i = space + 1;
        } else {
            let end = if j == i { i + 1 } else { j };
            ranges.push((i, end));
            i = end;
        }
    }
    if ranges.is_empty() {
        ranges.push((0, 0));
    }
    ranges
}

fn trim_end(chars: &[char], start: usize, mut end: usize) -> usize {
    while end > start && chars[end - 1] == ' ' {
        end -= 1;
    }
    end
}

/// Wrap `body` and prefix the first line with `first` and the rest with
/// `rest` (both the same visible width).
pub fn prefixed(first: &str, rest: &str, body: &str, width: usize) -> Vec<String> {
    let indent = theme::visible_width(first).max(theme::visible_width(rest));
    let avail = width.saturating_sub(indent).max(8);
    wrap_styled(body, avail)
        .into_iter()
        .enumerate()
        .map(|(i, line)| format!("{}{line}", if i == 0 { first } else { rest }))
        .collect()
}

// ── Markdown ────────────────────────────────────────────────────────────────

fn split_numbered(text: &str) -> Option<(&str, &str)> {
    let digits = text.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = &text[digits..];
    let body = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))?;
    Some((&text[..digits + 1], body))
}

fn is_table_line(line: &str) -> bool {
    line.len() > 1 && line.starts_with('|') && line.ends_with('|')
}

fn table_cells(line: &str) -> Vec<String> {
    let inner = line.trim().trim_start_matches('|').trim_end_matches('|');
    // Split on pipes outside inline code.
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut in_code = false;
    for ch in inner.chars() {
        match ch {
            '`' => {
                in_code = !in_code;
                current.push(ch);
            }
            '|' if !in_code => cells.push(std::mem::take(&mut current).trim().to_string()),
            _ => current.push(ch),
        }
    }
    cells.push(current.trim().to_string());
    cells
}

fn is_separator_row(cells: &[String]) -> bool {
    cells.iter().all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')))
}

/// A markdown table as aligned `│ a │ b │` rows, like the main transcript.
/// Falls back to clipped raw rows when it cannot fit.
fn table(rows: &[&str], width: usize, color: bool) -> Vec<String> {
    let parsed: Vec<Vec<String>> = rows.iter().map(|r| table_cells(r)).collect();
    let has_header = parsed.len() > 1 && is_separator_row(&parsed[1]);
    let body: Vec<&Vec<String>> = parsed.iter().filter(|r| !is_separator_row(r)).collect();
    let cols = body.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut widths = vec![0usize; cols];
    for row in &body {
        for (i, cell) in row.iter().enumerate() {
            let plain = crate::render::format_inline(cell, false);
            widths[i] = widths[i].max(theme::str_width(&plain));
        }
    }
    let total: usize = widths.iter().sum::<usize>() + cols * 3 + 1;
    let bar = |s: &str| theme::paint_hex(theme::SUBTLE, s, color);
    if total > width || cols == 0 {
        return rows
            .iter()
            .map(|r| theme::truncate_visible(&crate::render::format_inline(r, color), width))
            .collect();
    }
    let mut out = Vec::new();
    for (row_index, row) in body.iter().enumerate() {
        let mut line = bar("│");
        for (i, w) in widths.iter().enumerate() {
            let cell = row.get(i).map(String::as_str).unwrap_or("");
            let styled = if has_header && row_index == 0 {
                theme::paint_bold(theme::TEXT, &crate::render::format_inline(cell, false), color)
            } else {
                crate::render::format_inline(cell, color)
            };
            line.push(' ');
            line.push_str(&theme::pad_visible(&styled, *w));
            line.push(' ');
            line.push_str(&bar("│"));
        }
        out.push(line);
        if has_header && row_index == 0 {
            let segments: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
            out.push(bar(&format!("├{}┤", segments.join("┼"))));
        }
    }
    out
}

/// Render markdown into styled lines at `width`.
pub fn markdown(text: &str, width: usize, color: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_code = false;
    let mut last_blank = true;
    let clean = sanitize(text);
    let source: Vec<&str> = clean.lines().collect();
    let mut index = 0usize;
    while index < source.len() {
        let raw = source[index];
        index += 1;
        let trimmed = raw.trim();
        if !in_code && is_table_line(trimmed) {
            let mut rows = vec![trimmed];
            while index < source.len() && is_table_line(source[index].trim()) {
                rows.push(source[index].trim());
                index += 1;
            }
            out.extend(table(&rows, width, color));
            last_blank = false;
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            for part in wrap_styled(raw, width.saturating_sub(2).max(8)) {
                out.push(format!("  {}", theme::paint_hex(theme::INACTIVE, &part, color)));
            }
            last_blank = false;
            continue;
        }
        if trimmed.is_empty() {
            if !last_blank {
                out.push(String::new());
            }
            last_blank = true;
            continue;
        }
        last_blank = false;
        let indent = raw.len() - raw.trim_start().len();
        let pad = " ".repeat((indent / 2 * 2).min(8));
        if let Some(rest) = trimmed.strip_prefix('#') {
            let title = rest.trim_start_matches('#').trim();
            let body = theme::paint_bold(theme::TEXT, &crate::render::format_inline(title, false), color);
            out.extend(wrap_styled(&body, width));
            continue;
        }
        if trimmed.chars().all(|c| c == '-' || c == '*' || c == '_') && trimmed.len() >= 3 {
            out.push(theme::paint_hex(theme::SUBTLE, &"─".repeat(width.min(40)), color));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("> ").or_else(|| trimmed.strip_prefix('>').filter(|r| r.is_empty())) {
            let bar = format!("{} ", theme::paint_hex(theme::SUBTLE, "│", color));
            let body = theme::paint_italic(theme::MUTED, rest, color);
            out.extend(prefixed(&bar, &bar, &body, width));
            continue;
        }
        let bullet = ["- ", "* ", "+ ", "• "].iter().find_map(|m| trimmed.strip_prefix(m));
        if let Some(rest) = bullet {
            let first = format!("{pad}{} ", theme::paint_hex(theme::MUTED, "•", color));
            let cont = format!("{pad}  ");
            out.extend(prefixed(&first, &cont, &crate::render::format_inline(rest, color), width));
            continue;
        }
        if let Some((num, rest)) = split_numbered(trimmed) {
            let first = format!("{pad}{} ", theme::paint_hex(theme::MUTED, num, color));
            let cont = format!("{pad}{}", " ".repeat(theme::str_width(num) + 1));
            out.extend(prefixed(&first, &cont, &crate::render::format_inline(rest, color), width));
            continue;
        }
        out.extend(prefixed(&pad, &pad, &crate::render::format_inline(trimmed, color), width));
    }
    while out.last().map(|l| l.is_empty()).unwrap_or(false) {
        out.pop();
    }
    out
}

// ── Tool calls ──────────────────────────────────────────────────────────────

fn str_field<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| input.get(*k).and_then(|v| v.as_str()))
}

/// Render options shared by every builder.
#[derive(Clone)]
pub struct RenderCtx<'a> {
    pub width: usize,
    pub color: bool,
    pub cwd: &'a Path,
    pub subagents: &'a [SubagentRecord],
}

impl RenderCtx<'_> {
    /// Absolute paths inside the working directory read better relative.
    fn relative(&self, text: &str) -> String {
        let root = self.cwd.display().to_string();
        if root.len() < 2 {
            return text.to_string();
        }
        let inner = text.replace(&format!("{root}/"), "");
        // The bare working directory itself reads as `.`.
        let mut out = String::with_capacity(inner.len());
        let mut rest = inner.as_str();
        while let Some(pos) = rest.find(&root) {
            let after = rest[pos + root.len()..].chars().next();
            let whole = after.map(|c| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))).unwrap_or(true);
            out.push_str(&rest[..pos]);
            out.push_str(if whole { "." } else { &root });
            rest = &rest[pos + root.len()..];
        }
        out.push_str(rest);
        out
    }
}

/// `41s`, `1m 05s`: whole seconds, like the scrollback summaries.
pub fn short_duration(ms: u64) -> String {
    if ms < 60_000 {
        format!("{}s", ms / 1000)
    } else {
        theme::format_duration(ms)
    }
}

/// `200000` → `200,000`.
pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `● Verb(target)` exactly as scrollback prints it, wrapped instead of
/// clipped; subagents add their type: `● Task(desc) · Explore`.
fn tool_header(call: &ToolCall, bullet_hex: &str, ctx: &RenderCtx) -> Vec<String> {
    let color = ctx.color;
    let (mut verb, mut target) = crate::render::tool_verb_target(&call.name, &call.input, ctx.cwd);
    if call.creates && call.name == "Write" {
        verb = "Create".to_string();
    }
    if target.is_empty() && call.input.as_object().map(|o| o.is_empty()).unwrap_or(true) {
        target = call.target_hint.clone();
    }
    let target = sanitize(&target).replace('\n', " ⏎ ");
    let mut header = theme::paint_bold(theme::TEXT, &verb, color);
    if !target.is_empty() {
        header.push_str(&theme::paint_hex(theme::TEXT, &format!("({target})"), color));
    }
    if call.name == "Agent" {
        let kind = str_field(&call.input, &["subagent_type"]).unwrap_or("");
        if !kind.is_empty() && kind != "general-purpose" {
            header.push_str(&theme::paint_hex(theme::MUTED, &format!(" · {kind}"), color));
        }
    }
    let bullet = format!("{} ", theme::paint_hex(bullet_hex, glyph::BULLET, color));
    prefixed(&bullet, "  ", &header, ctx.width)
}

/// Lines between the header and the result for inputs the header does not
/// show (the subagent prompt, unusual arguments).
fn input_detail(call: &ToolCall, ctx: &RenderCtx) -> Vec<String> {
    let color = ctx.color;
    let width = ctx.width;
    let pad = "    ";
    let mut out = Vec::new();
    let shown: &[&str] = match call.name.as_str() {
        "Agent" => {
            if let Some(prompt) = str_field(&call.input, &["prompt"]) {
                for line in markdown(&ctx.relative(prompt), width.saturating_sub(4), false) {
                    out.push(format!("{pad}{}", theme::paint_hex(theme::MUTED, &line, color)));
                }
            }
            return out;
        }
        // The header and result already say everything.
        "Edit" | "MultiEdit" | "NotebookEdit" | "Write" | "TodoWrite" | "Read" | "WebFetch" | "WebSearch" | "Skill" => {
            return out
        }
        "Bash" => &["command", "description"],
        "Grep" | "Glob" => &["pattern", "path", "glob"],
        _ => {
            // Generic tools show their first two arguments in the header.
            return out;
        }
    };
    if let Some(object) = call.input.as_object() {
        for (key, value) in object {
            if shown.contains(&key.as_str()) || value.is_null() {
                continue;
            }
            let rendered = match value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let label = theme::paint_hex(theme::MUTED, &format!("{key}: "), color);
            let body = theme::paint_hex(theme::MUTED, &sanitize(&rendered), color);
            out.extend(prefixed(&format!("{pad}{label}"), &format!("{pad}  "), &body, width));
        }
    }
    out
}

/// Numbered rows of an edit computed from its input (used when the result
/// carries no diff, e.g. a failed edit). Numbers count from the snippet.
fn input_diff(old: &str, new: &str, width: usize, color: bool) -> Vec<String> {
    let unified = similar::TextDiff::from_lines(old, new).unified_diff().to_string();
    crate::render::diff_rows(&unified, width, color).2
}

/// `N additions and M removals`, as scrollback words it.
fn change_counts(adds: usize, dels: usize, color: bool) -> String {
    let num = |n: usize| theme::paint_bold(theme::TEXT, &n.to_string(), color);
    let mut parts = Vec::new();
    if adds > 0 {
        parts.push(format!("{} {}", num(adds), if adds == 1 { "addition" } else { "additions" }));
    }
    if dels > 0 {
        parts.push(format!("{} {}", num(dels), if dels == 1 { "removal" } else { "removals" }));
    }
    if parts.is_empty() {
        " (no changes)".to_string()
    } else {
        format!(" with {}", parts.join(" and "))
    }
}

/// Numbered code rows (Read results, written files).
fn numbered(lines: &[(usize, String)], width: usize, color: bool) -> Vec<String> {
    let gutter = lines.iter().map(|(n, _)| n.to_string().len()).max().unwrap_or(1);
    let mut out = Vec::new();
    for (n, text) in lines {
        let num = theme::paint_hex(theme::MUTED, &format!("{n:>gutter$} "), color);
        let cont = " ".repeat(gutter + 1);
        out.extend(prefixed(&num, &cont, &sanitize(text), width));
    }
    out
}

fn todo_rows(input: &Value, width: usize, color: bool) -> Vec<String> {
    let Some(todos) = input.get("todos").and_then(|v| v.as_array()) else {
        return vec![theme::paint_hex(theme::MUTED, "Updated todos", color)];
    };
    if todos.is_empty() {
        return vec![theme::paint_hex(theme::MUTED, "Cleared todos", color)];
    }
    let mut out = Vec::new();
    for todo in todos {
        let text = sanitize(str_field(todo, &["content", "subject"]).unwrap_or(""));
        let (mark, styled) = match str_field(todo, &["status"]).unwrap_or("pending") {
            "completed" => (
                theme::paint_hex(theme::MUTED, glyph::TODO_DONE, color),
                theme::style_hex(Some(theme::MUTED), None, "9", &text, color),
            ),
            "in_progress" => (
                theme::paint_bold(theme::TEXT, glyph::TODO_ACTIVE, color),
                theme::paint_bold(theme::TEXT, &text, color),
            ),
            _ => (
                theme::paint_hex(theme::TEXT, glyph::TODO_OPEN, color),
                theme::paint_hex(theme::TEXT, &text, color),
            ),
        };
        out.extend(prefixed(&format!("{mark} "), "  ", &styled, width));
    }
    out
}

/// Bash output without the `stdout:`/`stderr:` labels: stderr in red, a
/// non-zero exit code first, exit 0 hidden.
fn bash_rows(out: &str, is_error: bool, ctx: &RenderCtx) -> Vec<String> {
    let color = ctx.color;
    let width = ctx.width;
    if out.starts_with("Command started in the background.") {
        let id = out.lines().find_map(|l| l.strip_prefix("Task ID: ")).unwrap_or("").trim();
        return vec![theme::paint_hex(theme::MUTED, &format!("Running in the background · {id}"), color)];
    }
    let mut rows = Vec::new();
    let mut stderr = false;
    let mut structured = false;
    let mut exit: Option<String> = None;
    let mut saved: Option<String> = None;
    for line in out.lines() {
        match line.trim_end() {
            "stdout:" => {
                (stderr, structured) = (false, true);
                continue;
            }
            "stderr:" => {
                (stderr, structured) = (true, true);
                // The blank line separating the sections is not output.
                while rows.last().map(|r: &String| theme::visible_width(r) == 0).unwrap_or(false) {
                    rows.pop();
                }
                continue;
            }
            "(no output)" => continue,
            _ => {}
        }
        if let Some(code) = line.strip_prefix("Exit code: ") {
            exit = Some(code.trim().to_string());
            continue;
        }
        if let Some(path) = line.strip_prefix("[full output saved to ") {
            saved = Some(path.trim_end_matches(']').to_string());
            continue;
        }
        let hex = if stderr || (is_error && !structured) { theme::ERROR } else { theme::TEXT };
        for part in wrap_styled(&sanitize(line), width.max(8)) {
            rows.push(theme::paint_hex(hex, &part, color));
        }
    }
    while rows.last().map(|r| theme::visible_width(r) == 0).unwrap_or(false) {
        rows.pop();
    }
    while rows.first().map(|r| theme::visible_width(r) == 0).unwrap_or(false) {
        rows.remove(0);
    }
    let mut result = Vec::new();
    if let Some(code) = exit.filter(|c| c != "0") {
        result.push(theme::paint_hex(theme::ERROR, &format!("Exit code {code}"), color));
    }
    if rows.is_empty() && result.is_empty() {
        result.push(theme::paint_hex(theme::MUTED, "(No content)", color));
    }
    result.extend(rows);
    if let Some(path) = saved {
        result.push(theme::paint_hex(
            theme::MUTED,
            &format!("Full output saved to {}", theme::display_path(&path, ctx.cwd)),
            color,
        ));
    }
    result
}

/// `Read N lines` (or `Read N of M lines` when the tool stopped early), then
/// the numbered content.
fn read_rows(out: &str, ctx: &RenderCtx) -> Vec<String> {
    let color = ctx.color;
    if let Some(rest) = out.strip_prefix("[binary file: ") {
        let size = rest.rsplit_once('(').and_then(|(_, t)| t.split(')').next()).unwrap_or("");
        return vec![theme::paint_hex(theme::TEXT, &format!("Read binary file ({size})"), color)];
    }
    if let Some(summary) = crate::tools::fs_tools::image_read_summary(out) {
        return vec![theme::paint_hex(theme::TEXT, &summary, color)];
    }
    if out.ends_with("(empty file)") {
        return vec![format!("Read {} lines", theme::paint_bold(theme::TEXT, "0", color))];
    }
    let mut lines: Vec<(usize, String)> = Vec::new();
    let mut more = 0usize;
    for line in out.lines() {
        if let Some((num, text)) = line.split_once('\t') {
            if let Ok(n) = num.trim().parse::<usize>() {
                lines.push((n, text.to_string()));
                continue;
            }
        }
        if let Some(rest) = line.trim().strip_prefix("[... ") {
            more = rest.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
        }
    }
    let shown = lines.len();
    let last = lines.last().map(|(n, _)| *n).unwrap_or(0);
    let first = lines.first().map(|(n, _)| *n).unwrap_or(1);
    let bold = |n: usize| theme::paint_bold(theme::TEXT, &thousands(n), color);
    let unit = |n: usize| if n == 1 { "line" } else { "lines" };
    let summary = if more > 0 || first > 1 {
        let total = last + more;
        format!("Read {} of {} {}", bold(shown), bold(total), unit(total))
    } else {
        format!("Read {} {}", bold(shown), unit(shown))
    };
    let mut rows = vec![summary];
    rows.extend(numbered(&lines, ctx.width, color));
    rows
}

/// `Updated path with N additions and M removals` and the numbered diff.
fn edit_rows(call: &ToolCall, out: &str, ctx: &RenderCtx) -> Vec<String> {
    let color = ctx.color;
    let key = if call.name == "NotebookEdit" { "notebook_path" } else { "file_path" };
    let path = theme::display_path(str_field(&call.input, &[key]).unwrap_or(""), ctx.cwd);
    let diff = out.split_once('\n').map(|(_, rest)| rest).unwrap_or("");
    let (adds, dels, rows) = crate::render::diff_rows(diff, ctx.width, color);
    let mut result = vec![format!(
        "Updated {}{}",
        theme::paint_bold(theme::TEXT, &path, color),
        change_counts(adds, dels, color)
    )];
    result.extend(rows);
    result
}

/// Result rows under `⎿` (unconnected; the caller adds the connector).
fn result_body(call: &ToolCall, result: &str, ctx: &RenderCtx) -> Vec<String> {
    let color = ctx.color;
    let out = result.trim_end();
    let muted_all = |text: &str| -> Vec<String> {
        let clean = sanitize(&ctx.relative(text));
        let mut rows = Vec::new();
        for line in clean.lines() {
            for part in wrap_styled(line, ctx.width.max(8)) {
                rows.push(theme::paint_hex(theme::MUTED, &part, color));
            }
        }
        rows
    };
    if call.name == "Bash" {
        return bash_rows(out, call.is_error, ctx);
    }
    if call.is_error {
        let clean = sanitize(&ctx.relative(out));
        let mut rows = Vec::new();
        for (i, line) in clean.lines().filter(|l| !l.trim().is_empty()).enumerate() {
            let lower = line.to_ascii_lowercase();
            let text = if i == 0 && !lower.starts_with("error") && !lower.starts_with("interrupted") {
                format!("Error: {line}")
            } else {
                line.to_string()
            };
            for part in wrap_styled(&text, ctx.width.max(8)) {
                rows.push(theme::paint_hex(theme::ERROR, &part, color));
            }
        }
        if rows.is_empty() {
            rows.push(theme::paint_hex(theme::ERROR, "Error", color));
        }
        // Show what a failed edit tried to change.
        if call.name == "Edit" {
            let old = str_field(&call.input, &["old_string"]).unwrap_or("");
            let new = str_field(&call.input, &["new_string"]).unwrap_or("");
            rows.extend(input_diff(old, new, ctx.width, color));
        }
        return rows;
    }
    match call.name.as_str() {
        "Read" => read_rows(out, ctx),
        "Edit" | "MultiEdit" | "NotebookEdit" if out.contains("\n@@") => edit_rows(call, out, ctx),
        "Write" if out.contains("\n@@") => edit_rows(call, out, ctx),
        "Write" => {
            let content = str_field(&call.input, &["content"]).unwrap_or("");
            let count = content.lines().count();
            let path = theme::display_path(str_field(&call.input, &["file_path"]).unwrap_or(""), ctx.cwd);
            let mut rows = vec![format!(
                "Wrote {} {} to {}",
                theme::paint_bold(theme::TEXT, &thousands(count), color),
                if count == 1 { "line" } else { "lines" },
                theme::paint_bold(theme::TEXT, &path, color)
            )];
            let lines: Vec<(usize, String)> = content.lines().enumerate().map(|(i, l)| (i + 1, l.to_string())).collect();
            rows.extend(numbered(&lines, ctx.width, color));
            rows
        }
        "TodoWrite" => todo_rows(&call.input, ctx.width, color),
        "Skill" => vec![theme::paint_hex(theme::MUTED, "Loaded skill instructions", color)],
        "Agent" => markdown(&ctx.relative(strip_agent_hint(out)), ctx.width, color),
        _ if out.trim().is_empty() => vec![theme::paint_hex(theme::MUTED, "(No content)", color)],
        _ => muted_all(out),
    }
}

/// How many result lines stay visible when a long result is collapsed.
pub const COLLAPSED_LINES: usize = 8;

fn collapse_hint(hidden: usize, color: bool) -> String {
    theme::paint_hex(theme::MUTED, &format!("{} +{hidden} lines (enter to expand)", glyph::ELLIPSIS), color)
}

/// Result lines of a tool call under `⎿`. Returns the lines and whether the
/// result is long enough to be collapsible.
fn result_lines(call: &ToolCall, collapsed: bool, ctx: &RenderCtx) -> (Vec<String>, bool) {
    let color = ctx.color;
    let first = format!("  {}  ", theme::paint_hex(theme::SUBTLE, glyph::RESULT, color));
    let rest = "     ";
    let inner = RenderCtx { width: ctx.width.saturating_sub(5).max(8), ..ctx.clone() };
    let mut body: Vec<String> = Vec::new();
    // Subagents lead with their status line, as in scrollback.
    if call.name == "Agent" {
        if let Some(record) = call.subagent_id.as_ref().and_then(|id| ctx.subagents.iter().find(|r| &r.id == id)) {
            let counts = theme::paint_hex(
                theme::MUTED,
                &format!(
                    "({} tool use{} · {})",
                    record.tool_calls,
                    if record.tool_calls == 1 { "" } else { "s" },
                    short_duration(record_duration(record))
                ),
                color,
            );
            let status = match record.status.as_str() {
                "done" => theme::paint_hex(theme::TEXT, "Done", color),
                "error" => theme::paint_hex(theme::ERROR, "Failed", color),
                "interrupted" => theme::paint_hex(theme::WARNING, "Interrupted", color),
                _ => theme::paint_hex(theme::TEXT, "Running", color),
            };
            body.push(format!("{status} {counts}"));
        }
    }
    match &call.result {
        Some(result) => body.extend(result_body(call, result, &inner)),
        None if body.is_empty() => body.push(theme::paint_hex(theme::MUTED, "No result recorded", color)),
        None => {}
    }
    // The summary row always shows; long bodies collapse after it.
    let collapsible = body.len() > COLLAPSED_LINES + 2;
    let take = if collapsible && collapsed { COLLAPSED_LINES } else { body.len() };
    let mut out = Vec::new();
    for (i, line) in body.iter().take(take).enumerate() {
        if i > 0 && line.is_empty() {
            out.push(String::new());
        } else {
            out.push(format!("{}{line}", if i == 0 { first.as_str() } else { rest }));
        }
    }
    if collapsible && collapsed {
        out.push(format!("{rest}{}", collapse_hint(body.len() - take, color)));
    }
    (out, collapsible)
}

/// Header + input detail + result for one tool call.
pub fn tool_block(call: &ToolCall, collapsed: bool, ctx: &RenderCtx) -> (Vec<String>, bool) {
    let bullet_hex = match (&call.result, call.is_error) {
        (None, _) => theme::MUTED,
        (Some(_), true) => theme::ERROR,
        (Some(_), false) => theme::SUCCESS,
    };
    let mut out = tool_header(call, bullet_hex, ctx);
    let detail = input_detail(call, ctx);
    let (result, collapsible) = result_lines(call, collapsed, ctx);
    let detail_long = detail.len() > COLLAPSED_LINES + 2;
    if collapsed && detail_long {
        out.extend(detail.iter().take(COLLAPSED_LINES).cloned());
        out.push(format!("    {}", collapse_hint(detail.len() - COLLAPSED_LINES, ctx.color)));
    } else {
        out.extend(detail);
    }
    out.extend(result);
    (out, collapsible || detail_long)
}

// ── Other blocks ────────────────────────────────────────────────────────────

pub fn user_block(text: &str, ctx: &RenderCtx) -> Vec<String> {
    let first = format!("{} ", theme::paint_hex(theme::MUTED, glyph::USER, ctx.color));
    let body = theme::paint_hex(theme::TEXT, ctx.relative(&sanitize(text)).trim(), ctx.color);
    prefixed(&first, "  ", &body, ctx.width)
}

/// Injected context under a friendly label: `· Auto-review findings`, with
/// its markdown body below when expanded. A one-line body sits on the label
/// row.
pub fn meta_block(text: &str, collapsed: bool, ctx: &RenderCtx) -> (Vec<String>, bool) {
    let color = ctx.color;
    let (tag, body) = split_meta(&sanitize(text));
    let body = strip_preamble(tag.split(':').next().unwrap_or(""), &body);
    let label = meta_label(&tag);
    let dot = format!("{} ", theme::paint_hex(theme::SUBTLE, glyph::DOT, color));
    let lines: Vec<String> = markdown(&ctx.relative(&body), ctx.width.saturating_sub(2), color);
    let one_line = lines.len() == 1 && theme::visible_width(&lines[0]) + theme::str_width(&label) + 4 <= ctx.width;
    if lines.is_empty() || one_line {
        let mut row = theme::paint_hex(theme::MUTED, &label, color);
        if let Some(line) = lines.first() {
            row.push_str(&theme::paint_hex(theme::MUTED, ": ", color));
            row.push_str(line);
        }
        return (vec![format!("{dot}{row}")], false);
    }
    let mut out = vec![format!("{dot}{}", theme::paint_hex(theme::MUTED, &label, color))];
    if collapsed {
        out.push(format!("  {}", collapse_hint(lines.len(), color)));
    } else {
        out.extend(lines.into_iter().map(|l| if l.is_empty() { l } else { format!("  {l}") }));
    }
    (out, true)
}

/// Divider where the conversation was compacted.
pub fn compacted_block(ctx: &RenderCtx) -> Vec<String> {
    let text = "── conversation compacted · summary below ──";
    vec![theme::paint_hex(theme::MUTED, &theme::truncate_visible(text, ctx.width), ctx.color)]
}

pub fn thinking_block(text: &str, ctx: &RenderCtx) -> Vec<String> {
    let mut out = vec![theme::style_hex(Some(theme::MUTED), None, "3", "✻ Thinking", ctx.color)];
    let clean = sanitize(text);
    for line in clean.trim().lines() {
        if line.trim().is_empty() {
            if out.last().map(|l| !l.is_empty()).unwrap_or(false) {
                out.push(String::new());
            }
            continue;
        }
        // Hang list items so wrapped lines align after the marker.
        let trimmed = line.trim_start();
        let lead = line.len() - trimmed.len();
        let marker = ["- ", "* ", "• "]
            .iter()
            .find(|m| trimmed.starts_with(**m))
            .map(|m| m.len())
            .or_else(|| split_numbered(trimmed).map(|(num, _)| num.len() + 1))
            .unwrap_or(0);
        let hang = " ".repeat(lead.min(8) + marker);
        let parts = wrap_styled(line.trim_end(), ctx.width.saturating_sub(2 + hang.len()).max(8));
        for (i, part) in parts.iter().enumerate() {
            let pad = if i == 0 { "" } else { hang.as_str() };
            let text = if i == 0 { part.as_str() } else { part.trim_start() };
            out.push(format!("  {pad}{}", theme::style_hex(Some(theme::INACTIVE), None, "2;3", text, ctx.color)));
        }
    }
    out
}

pub fn prose_block(text: &str, ctx: &RenderCtx) -> Vec<String> {
    let body = markdown(text, ctx.width.saturating_sub(2), ctx.color);
    body.into_iter()
        .enumerate()
        .map(|(i, line)| {
            if i == 0 {
                format!("{} {line}", theme::paint_hex(theme::BRAND, glyph::BULLET, ctx.color))
            } else if line.is_empty() {
                line
            } else {
                format!("  {line}")
            }
        })
        .collect()
}

pub fn report_block(text: &str, ctx: &RenderCtx) -> Vec<String> {
    let mut out = vec![theme::paint_bold(theme::TEXT, "Report", ctx.color)];
    for line in markdown(text, ctx.width.saturating_sub(2), ctx.color) {
        out.push(if line.is_empty() { line } else { format!("  {line}") });
    }
    out
}

pub fn notice_block(text: &str, ctx: &RenderCtx) -> Vec<String> {
    let first = format!("{} ", theme::paint_hex(theme::SUBTLE, glyph::DOT, ctx.color));
    prefixed(&first, "  ", &theme::paint_hex(theme::MUTED, sanitize(text).trim(), ctx.color), ctx.width)
}

// ── Documents ───────────────────────────────────────────────────────────────

/// A selectable block in a document.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Index of the event this block renders (stable across re-renders).
    pub event: usize,
    /// First and one-past-last document line.
    pub start: usize,
    pub end: usize,
    pub collapsible: bool,
    pub subagent: Option<String>,
}

/// Rendered, scrollable lines plus the selectable blocks inside them.
#[derive(Clone, Debug, Default)]
pub struct Doc {
    pub lines: Vec<String>,
    /// Plain text of every line, for search.
    pub plain: Vec<String>,
    pub items: Vec<Item>,
    /// First line of every event, indexed by event (for keeping the reading
    /// position across re-renders).
    pub blocks: Vec<usize>,
}

impl Doc {
    pub fn push(&mut self, line: String) {
        self.plain.push(strip_ansi(&line));
        self.lines.push(line);
    }

    pub fn extend(&mut self, lines: impl IntoIterator<Item = String>) {
        for line in lines {
            self.push(line);
        }
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn item_for_event(&self, event: usize) -> Option<usize> {
        self.items.iter().position(|item| item.event == event)
    }
}

/// How collapsible blocks are shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fold {
    /// Everything expanded (subagent sessions, inline printing).
    None,
    /// Long blocks collapsed unless their event index is in `toggled`.
    Auto,
}

/// Build the document for a list of events. `toggled` flips the default fold
/// state of the events it contains.
pub fn build_doc(events: &[Event], ctx: &RenderCtx, fold: Fold, toggled: &HashSet<usize>) -> Doc {
    let mut doc = Doc::default();
    for (index, event) in events.iter().enumerate() {
        if !doc.is_empty() {
            doc.push(String::new());
        }
        let start = doc.len();
        doc.blocks.push(start);
        let flipped = toggled.contains(&index);
        let (lines, item) = match event {
            Event::User(text) => (user_block(text, ctx), None),
            Event::Meta(text) => {
                let collapsed = fold == Fold::None && flipped || fold == Fold::Auto && !flipped;
                let (lines, collapsible) = meta_block(text, collapsed, ctx);
                (lines, Some((collapsible, None)))
            }
            Event::Thinking(text) => (thinking_block(text, ctx), None),
            Event::Text(text) => (prose_block(text, ctx), None),
            Event::Report(text) => (report_block(text, ctx), None),
            Event::Notice(text) => (notice_block(text, ctx), None),
            Event::Compacted => (compacted_block(ctx), None),
            Event::Tool(call) => {
                let collapsed = match fold {
                    Fold::None => flipped,
                    Fold::Auto => !flipped,
                };
                let (lines, collapsible) = tool_block(call, collapsed, ctx);
                (lines, Some((collapsible, call.subagent_id.clone())))
            }
        };
        doc.extend(lines);
        if let Some((collapsible, subagent)) = item {
            doc.items.push(Item {
                event: index,
                start,
                end: doc.len(),
                collapsible,
                subagent,
            });
        }
    }
    doc
}

// ── Subagent list ───────────────────────────────────────────────────────────

pub fn status_hex(status: &str) -> &'static str {
    match status {
        "done" => theme::SUCCESS,
        "running" => theme::BRAND,
        "interrupted" => theme::WARNING,
        _ => theme::ERROR,
    }
}

pub fn record_duration(record: &SubagentRecord) -> u64 {
    if record.status == "running" {
        chrono::DateTime::parse_from_rfc3339(&record.started_at)
            .map(|start| (chrono::Utc::now() - start.with_timezone(&chrono::Utc)).num_milliseconds().max(0) as u64)
            .unwrap_or(record.duration_ms)
    } else {
        record.duration_ms
    }
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Nesting depth of each record (children of subagents are indented) in
/// display order: parents first, children right after their parent.
pub fn list_order(records: &[SubagentRecord]) -> Vec<(usize, usize)> {
    let ids: HashSet<&str> = records.iter().map(|r| r.id.as_str()).collect();
    let mut out = Vec::new();
    fn visit(records: &[SubagentRecord], parent: Option<&str>, depth: usize, ids: &HashSet<&str>, out: &mut Vec<(usize, usize)>) {
        for (i, record) in records.iter().enumerate() {
            let is_child = match parent {
                Some(p) => record.parent_id == p,
                None => !ids.contains(record.parent_id.as_str()),
            };
            if is_child && depth < 6 {
                out.push((i, depth));
                visit(records, Some(&record.id), depth + 1, ids, out);
            }
        }
    }
    visit(records, None, 0, &ids, &mut out);
    out
}

/// Two lines describing one subagent in the list: the summary row and a muted
/// detail row (first line of the report, or what it was asked to do).
pub fn list_row(record: &SubagentRecord, depth: usize, selected: bool, width: usize, color: bool) -> Vec<String> {
    let pointer = if selected {
        theme::paint_hex(theme::BRAND, glyph::POINTER, color)
    } else {
        " ".to_string()
    };
    let indent = "  ".repeat(depth);
    let hex = status_hex(&record.status);
    let sep = theme::paint_hex(theme::SUBTLE, " · ", color);
    let desc_full = sanitize(&record.description).replace('\n', " ");
    let uses = plural(record.tool_calls, "tool use");
    let duration = short_duration(record_duration(record));
    // What the row keeps as it narrows: the description identifies the
    // agent, so counts go first, then the type shrinks, then the status word.
    let layouts: [(bool, Option<usize>, bool, bool); 5] = [
        (true, None, true, true),
        (true, None, false, true),
        (true, Some(10), false, true),
        (true, Some(10), false, false),
        (false, Some(8), false, false),
    ];
    let row_for = |(show_status, type_max, show_uses, show_time): (bool, Option<usize>, bool, bool), desc_room: usize| {
        let kind = match type_max {
            Some(max) => theme::truncate_visible(&record.agent_type, max),
            None => record.agent_type.clone(),
        };
        let type_style = if selected { theme::paint_bold(theme::TEXT, &kind, color) } else { theme::paint_hex(theme::TEXT, &kind, color) };
        let mut row = format!("{pointer} {indent}{} ", theme::paint_hex(hex, glyph::BULLET, color));
        if show_status {
            row.push_str(&theme::paint_hex(theme::MUTED, &record.status, color));
            row.push_str(&sep);
        }
        row.push_str(&type_style);
        row.push_str(&sep);
        row.push_str(&theme::paint_hex(theme::TEXT, &theme::truncate_visible(&desc_full, desc_room.max(1)), color));
        let meta = match (show_uses, show_time) {
            (true, true) => format!("{uses} · {duration}"),
            (false, true) => duration.clone(),
            _ => String::new(),
        };
        if !meta.is_empty() {
            row.push_str(&sep);
            row.push_str(&theme::paint_hex(theme::MUTED, &meta, color));
        }
        row
    };
    let desc_w = theme::str_width(&desc_full);
    let row = layouts
        .iter()
        .map(|layout| row_for(*layout, desc_w))
        .find(|row| theme::visible_width(row) <= width)
        .unwrap_or_else(|| {
            let last = layouts[layouts.len() - 1];
            let without_desc = theme::visible_width(&row_for(last, 0)).saturating_sub(1);
            row_for(last, width.saturating_sub(without_desc).max(8))
        });
    let detail_src = if !record.report.trim().is_empty() {
        record.report.as_str()
    } else {
        record.prompt.as_str()
    };
    // Paths inside the working directory read better relative.
    let cwd_prefix = std::env::current_dir()
        .map(|d| format!("{}/", d.display()))
        .unwrap_or_default();
    let detail_src = if cwd_prefix.len() > 1 { detail_src.replace(&cwd_prefix, "") } else { detail_src.to_string() };
    let detail_line = sanitize(&detail_src)
        .lines()
        .map(|l| l.trim().to_string())
        // Skip headings, rules, and table rows: the first sentence says more.
        .find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('|') && !l.starts_with("---"))
        .unwrap_or_default();
    let mut out = vec![theme::truncate_visible(&row, width)];
    let pad = format!("  {indent}  ");
    let room = width.saturating_sub(pad.len() + 5).max(8);
    if !detail_line.is_empty() {
        out.push(format!(
            "{pad}{}  {}",
            theme::paint_hex(theme::SUBTLE, glyph::RESULT, color),
            theme::paint_hex(theme::MUTED, &theme::truncate_visible(&strip_md_inline(&detail_line), room), color)
        ));
    }
    out
}

fn strip_md_inline(text: &str) -> String {
    text.replace("**", "").replace('`', "")
}

/// Header rows for a subagent session: the description, then one muted line
/// of facts.
pub fn session_header(record: &SubagentRecord, width: usize, color: bool) -> Vec<String> {
    let started = chrono::DateTime::parse_from_rfc3339(&record.started_at)
        .map(|t| t.with_timezone(&chrono::Local).format("started %H:%M:%S").to_string())
        .unwrap_or_default();
    let mut facts = vec![
        record.status.clone(),
        record.model.clone(),
        short_duration(record_duration(record)),
        if record.turns > 0 { plural(record.turns, "turn") } else { String::new() },
        plural(record.tool_calls, "tool use"),
    ];
    if !started.is_empty() {
        facts.push(started);
    }
    facts.retain(|f| !f.is_empty());
    let mut out = prefixed("", "", &theme::paint_bold(theme::TEXT, &sanitize(&record.description), color), width);
    // Facts are in order of importance; drop from the end rather than wrap.
    let mut shown = facts.len();
    while shown > 1 && theme::str_width(&facts[..shown].join(" · ")) > width {
        shown -= 1;
    }
    out.extend(prefixed("", "", &theme::paint_hex(theme::MUTED, &facts[..shown].join(" · "), color), width));
    out
}

/// The whole session document for one subagent.
pub fn session_doc(record: &SubagentRecord, events: &[Event], ctx: &RenderCtx) -> Doc {
    let mut doc = Doc::default();
    doc.extend(session_header(record, ctx.width, ctx.color));
    doc.push(String::new());
    let body = build_doc(events, ctx, Fold::None, &HashSet::new());
    if body.is_empty() {
        doc.push(theme::paint_hex(theme::MUTED, "Nothing recorded yet", ctx.color));
    }
    let offset = doc.len();
    for item in body.items {
        doc.items.push(Item { start: item.start + offset, end: item.end + offset, ..item });
    }
    doc.blocks = body.blocks.iter().map(|b| b + offset).collect();
    doc.lines.extend(body.lines);
    doc.plain.extend(body.plain);
    doc
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx(width: usize) -> RenderCtx<'static> {
        RenderCtx { width, color: false, cwd: Path::new("/w"), subagents: &[] }
    }

    #[test]
    fn wrap_styled_keeps_styles_per_line() {
        let text = "\x1b[1mhello brave new world\x1b[0m";
        let lines = wrap_styled(text, 11);
        assert_eq!(lines.iter().map(|l| strip_ansi(l)).collect::<Vec<_>>(), vec!["hello brave", "new world"]);
        assert!(lines[0].starts_with("\x1b[1m") && lines[0].ends_with("\x1b[0m"));
        assert!(lines[1].starts_with("\x1b[1m"), "style reopened: {:?}", lines[1]);
        for line in &lines {
            assert!(theme::visible_width(line) <= 11);
        }
    }

    #[test]
    fn wrap_styled_handles_wide_chars_and_long_tokens() {
        let lines = wrap_styled("日本語のテキスト", 6);
        assert_eq!(lines, vec!["日本語", "のテキ", "スト"]);
        let lines = wrap_styled("abcdefghij", 4);
        assert_eq!(lines, vec!["abcd", "efgh", "ij"]);
        // A wide char never splits and never stalls at width 1.
        assert_eq!(wrap_styled("日本", 1), vec!["日", "本"]);
        assert_eq!(wrap_styled("", 10), vec![""]);
        assert_eq!(wrap_styled("a\n\nb", 10), vec!["a", "", "b"]);
    }

    #[test]
    fn wrap_styled_keeps_indent_and_drops_break_spaces() {
        let lines = wrap_styled("    indented words here", 12);
        assert_eq!(lines[0], "    indented");
        assert_eq!(lines[1], "words here");
    }

    #[test]
    fn sanitize_strips_controls() {
        assert_eq!(sanitize("a\x1b[31mred\x1b[0m\tb\x07"), "ared    b");
    }

    #[test]
    fn messages_become_events_with_results_attached() {
        let messages = vec![
            Message::user_text("list files"),
            Message::assistant_blocks(vec![
                Block::Thinking { thinking: "plan".into(), signature: None },
                Block::Text { text: "Sure.".into() },
                Block::ToolUse { id: "t1".into(), name: "Agent".into(), input: json!({"description": "scan", "prompt": "go"}) },
            ]),
            Message::user_blocks(vec![Block::ToolResult {
                tool_use_id: "t1".into(),
                content: "found 3\n\n[agent_id: s-sub-1-abc]".into(),
                is_error: false,
            }]),
            Message::user_text("<system-reminder>x</system-reminder>"),
        ];
        let events = events_from_messages(&messages);
        assert!(matches!(events[0], Event::User(_)));
        assert!(matches!(events[1], Event::Thinking(_)));
        assert!(matches!(events[2], Event::Text(_)));
        match &events[3] {
            Event::Tool(call) => {
                assert_eq!(call.subagent_id.as_deref(), Some("s-sub-1-abc"));
                assert_eq!(call.result.as_deref(), Some("found 3\n\n[agent_id: s-sub-1-abc]"));
            }
            other => panic!("expected tool, got {other:?}"),
        }
        assert!(matches!(events[4], Event::Meta(_)));
    }

    #[test]
    fn tool_block_shows_full_result_or_collapses() {
        let output: String = (1..=50).map(|i| format!("line {i}\n")).collect();
        let call = ToolCall {
            name: "Bash".into(),
            input: json!({"command": "seq 50", "description": "count"}),
            result: Some(output),
            ..ToolCall::default()
        };
        let (full, collapsible) = tool_block(&call, false, &ctx(60));
        assert!(collapsible);
        assert_eq!(full[0], "● Bash(seq 50)");
        assert_eq!(full[1], "  ⎿  line 1");
        assert_eq!(full.last().unwrap(), "     line 50");
        assert_eq!(full.len(), 51);
        let (short, _) = tool_block(&call, true, &ctx(60));
        assert_eq!(short.len(), 1 + COLLAPSED_LINES + 1);
        assert!(short.last().unwrap().contains("+42 lines"));
    }

    #[test]
    fn edit_tool_renders_like_scrollback() {
        let call = ToolCall {
            name: "Edit".into(),
            input: json!({"file_path": "/w/src/a.rs", "old_string": "let x = 1;\n", "new_string": "let x = 2;\n"}),
            result: Some("Updated src/a.rs.\n--- before\n+++ after\n@@ -1,2 +1,2 @@\n fn a() {\n-let x = 1;\n+let x = 2;\n".into()),
            ..ToolCall::default()
        };
        let (lines, _) = tool_block(&call, false, &ctx(60));
        assert_eq!(lines[0], "● Update(src/a.rs)");
        assert_eq!(lines[1], "  ⎿  Updated src/a.rs with 1 addition and 1 removal");
        assert!(lines.iter().all(|l| !l.contains("@@") && !l.contains("--- before")), "{lines:#?}");
        assert!(lines.iter().any(|l| l.trim_start().starts_with("2 - let x = 1;")), "{lines:#?}");
        assert!(lines.iter().any(|l| l.trim_start().starts_with("2 + let x = 2;")), "{lines:#?}");
    }

    #[test]
    fn writes_to_new_files_read_as_create() {
        let write = |path: &str| {
            Event::Tool(ToolCall {
                name: "Write".into(),
                input: json!({"file_path": path, "content": "x\n"}),
                result: Some("Wrote 2 bytes.".into()),
                ..ToolCall::default()
            })
        };
        let read = Event::Tool(ToolCall {
            name: "Read".into(),
            input: json!({"file_path": "/w/old.py"}),
            result: Some("     1\tx".into()),
            ..ToolCall::default()
        });
        let mut events = vec![write("/w/new.py"), read, write("/w/old.py"), write("/w/new.py")];
        mark_creates(&mut events);
        let heads: Vec<String> = events.iter().map(|e| match e {
            Event::Tool(call) => tool_block(call, false, &ctx(60)).0[0].clone(),
            _ => String::new(),
        }).collect();
        assert_eq!(heads, vec!["● Create(new.py)", "● Read(old.py)", "● Update(old.py)", "● Update(new.py)"]);
    }

    #[test]
    fn bash_hides_labels_and_exit_zero() {
        let mut call = ToolCall {
            name: "Bash".into(),
            input: json!({"command": "ls"}),
            result: Some("stdout:\na\nb\n\nExit code: 0".into()),
            ..ToolCall::default()
        };
        let (lines, _) = tool_block(&call, false, &ctx(60));
        assert_eq!(lines, vec!["● Bash(ls)", "  ⎿  a", "     b"]);
        call.result = Some("stdout:\na\n\nstderr:\noops\n\nExit code: 2".into());
        call.is_error = true;
        let (lines, _) = tool_block(&call, false, &ctx(60));
        assert_eq!(lines, vec!["● Bash(ls)", "  ⎿  Exit code 2", "     a", "     oops"]);
    }

    #[test]
    fn todos_render_once_with_boxes() {
        let call = ToolCall {
            name: "TodoWrite".into(),
            input: json!({"todos": [
                {"content": "a", "status": "completed"},
                {"content": "b", "status": "in_progress"},
                {"content": "c", "status": "pending"}
            ]}),
            result: Some("Updated 3 todos:\n[x] a\n[~] b\n[ ] c".into()),
            ..ToolCall::default()
        };
        let (lines, _) = tool_block(&call, false, &ctx(60));
        assert_eq!(lines, vec!["● Update Todos", "  ⎿  ☒ a", "     ◼ b", "     ☐ c"]);
    }

    #[test]
    fn subagent_header_matches_scrollback() {
        let call = ToolCall {
            name: "Agent".into(),
            input: json!({"description": "scan", "prompt": "look at /w/src/a.rs", "subagent_type": "Explore"}),
            result: Some("found it".into()),
            ..ToolCall::default()
        };
        let (lines, _) = tool_block(&call, false, &ctx(60));
        assert_eq!(lines[0], "● Task(scan) · Explore");
        assert_eq!(lines[1], "    look at src/a.rs");
    }

    #[test]
    fn read_summary_counts_the_whole_file() {
        let mut out: String = (1..=3).map(|i| format!("{i:>6}\t{i}\n")).collect();
        out.push_str("\n[... 199997 more lines; call Read with offset=4 to continue ...]");
        let call = ToolCall {
            name: "Read".into(),
            input: json!({"file_path": "/w/big.txt"}),
            result: Some(out),
            ..ToolCall::default()
        };
        let (lines, _) = tool_block(&call, false, &ctx(60));
        assert_eq!(lines[1], "  ⎿  Read 3 of 200,000 lines");
        assert_eq!(lines[2], "     1 1");
        assert_eq!(lines.len(), 5);
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(thousands(999), "999");
    }

    #[test]
    fn followups_are_system_notes_not_prompts() {
        let legacy = "Auto-review findings (an isolated code-reviewer subagent checked the 2 files changed this turn). Fix the real issues; ignore suggestions that are wrong.\n\n- **bug** in `a.rs`";
        let events = events_from_messages(&[Message::user_text("go"), Message::user_text(legacy)]);
        assert!(matches!(&events[1], Event::Meta(_)), "{events:?}");
        assert_eq!(followup_note(legacy, &ctx(60)).unwrap(), vec!["· Auto-review findings: • bug in a.rs"]);
        let tagged = "<auto_verify>\nPreamble.\n\n1. one\n2. two\n</auto_verify>";
        let note = followup_note(tagged, &ctx(60)).unwrap();
        assert_eq!(note[0], "· Auto-review findings");
        assert!(note[1].contains("+2 lines (ctrl+o to expand)"), "{note:?}");
        assert_eq!(
            followup_note("Stop hook feedback: run the tests\nAddress this before finishing.", &ctx(60)).unwrap(),
            vec!["· Stop hook feedback: run the tests"]
        );
        assert!(followup_note("<system-reminder>x</system-reminder>", &ctx(60)).is_none());
        assert!(followup_note("fix the bug", &ctx(60)).is_none());
    }

    #[test]
    fn steer_is_a_user_turn_and_context_gets_labels() {
        let messages = vec![
            Message::user_text("go"),
            Message::user_text("<steer>\nalso tests\n</steer>"),
            Message::user_text("<auto_verify>\nAn isolated reviewer looked.\n\n- **bug** in `a.rs`\n</auto_verify>"),
        ];
        let events = events_from_messages(&messages);
        assert!(matches!(&events[1], Event::User(t) if t == "also tests"));
        let Event::Meta(text) = &events[2] else { panic!("meta expected") };
        let (lines, collapsible) = meta_block(text, false, &ctx(60));
        assert!(!collapsible);
        assert_eq!(lines, vec!["· Auto-review findings: • bug in a.rs"]);
        assert_eq!(meta_label("system-reminder"), "System reminder");
        assert_eq!(meta_label("odd_tag"), "Odd tag");
        assert_eq!(meta_label("skill_content:pdf"), "Skill · pdf");
    }

    #[test]
    fn messages_kept_verbatim_by_a_compaction_show_once() {
        use crate::sessions::SessionRecord;
        let first = Message::user_text("build it");
        let a1 = Message::assistant_text("step one");
        let a2 = Message::assistant_text("step two");
        let summary = Message::user_text("<conversation_summary>\nThis summary replaces earlier messages (compaction 1).\n\n## Summary\nStarted.\n</conversation_summary>");
        let after = Message::assistant_text("step three");
        let record = |m: &Message| serde_json::to_string(&SessionRecord::Message { message: m.clone(), timestamp: String::new() }).unwrap();
        let current = vec![summary.clone(), a1.clone(), a2.clone(), after.clone()];
        let log = [
            record(&first),
            record(&a1),
            record(&a2),
            serde_json::to_string(&SessionRecord::Snapshot { messages: vec![summary, a1, a2] }).unwrap(),
            record(&after),
        ]
        .join("\n");
        let texts: Vec<String> = session_events(&current, Some(&log))
            .iter()
            .filter_map(|e| match e {
                Event::Text(t) => Some(t.clone()),
                Event::Compacted => Some("|".into()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["step one", "step two", "|", "step three"]);
    }

    #[test]
    fn compaction_recovers_earlier_turns_from_the_log() {
        use crate::sessions::SessionRecord;
        let first = Message::user_text("build it");
        let answer = Message::assistant_text("built");
        let pending = Message::user_text("now test it");
        let summary = Message::user_text("<conversation_summary>\nThis summary replaces earlier messages.\n\nWe built it.\n</conversation_summary>");
        let ack = Message::assistant_text(SUMMARY_ACK);
        let after = Message::assistant_text("tests pass");
        let record = |m: &Message| serde_json::to_string(&SessionRecord::Message { message: m.clone(), timestamp: String::new() }).unwrap();
        let current = vec![summary.clone(), ack.clone(), pending.clone(), after.clone()];
        let log = [
            record(&first),
            record(&answer),
            record(&pending),
            serde_json::to_string(&SessionRecord::Snapshot { messages: vec![summary, ack, pending] }).unwrap(),
            record(&after),
        ]
        .join("\n");
        let events = session_events(&current, Some(&log));
        let kinds: Vec<String> = events
            .iter()
            .map(|e| match e {
                Event::User(t) => format!("user:{t}"),
                Event::Text(t) => format!("text:{t}"),
                Event::Meta(t) => format!("meta:{}", split_meta(t).0),
                Event::Compacted => "compacted".into(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            vec!["user:build it", "text:built", "user:now test it", "compacted", "meta:conversation_summary", "text:tests pass"]
        );
        // Without a log the divider still marks the compaction.
        let events = session_events(&current, None);
        assert!(matches!(events[0], Event::Compacted));
        let (lines, _) = meta_block(&split_meta_text(&events), true, &ctx(60));
        assert_eq!(lines[0], "· Conversation summary: We built it.");
    }

    fn split_meta_text(events: &[Event]) -> String {
        events.iter().find_map(|e| if let Event::Meta(t) = e { Some(t.clone()) } else { None }).unwrap()
    }

    #[test]
    fn markdown_keeps_dunders_and_code_in_bold() {
        assert_eq!(crate::render::format_inline("invoicer/__init__.py", false), "invoicer/__init__.py");
        assert_eq!(crate::render::format_inline("see __init__.py and _x_", false), "see __init__.py and x");
        assert_eq!(crate::render::format_inline("**`code`** and __bold__", false), "code and bold");
        assert_eq!(crate::render::format_inline("a_b_c and _it_.", false), "a_b_c and it.");
    }

    #[test]
    fn doc_items_track_tool_lines() {
        let events = vec![
            Event::User("hi".into()),
            Event::Tool(ToolCall { name: "Read".into(), input: json!({"file_path": "/w/a"}), result: Some("x".into()), ..ToolCall::default() }),
        ];
        let doc = build_doc(&events, &ctx(40), Fold::Auto, &HashSet::new());
        assert_eq!(doc.items.len(), 1);
        let item = &doc.items[0];
        assert_eq!(item.event, 1);
        assert_eq!(doc.plain[item.start], "● Read(a)");
        assert_eq!(item.end, doc.len());
        for line in &doc.lines {
            assert!(theme::visible_width(line) <= 40, "too wide: {line}");
        }
    }

    #[test]
    fn markdown_lists_and_code() {
        let lines = markdown("# Title\n\n- one **two**\n1. first\n```\ncode  here\n```", 40, false);
        assert_eq!(lines, vec!["Title", "", "• one two", "1. first", "  code  here"]);
    }

    #[test]
    fn list_order_nests_children() {
        let mk = |id: &str, parent: &str| SubagentRecord {
            id: id.into(),
            agent_type: "Explore".into(),
            description: "d".into(),
            model: "m".into(),
            parent_id: parent.into(),
            status: "done".into(),
            started_at: String::new(),
            duration_ms: 1000,
            turns: 1,
            tool_calls: 2,
            thinking: String::new(),
            report: String::new(),
            entries: Vec::new(),
            prompt: String::new(),
            session_dir: String::new(),
        };
        let records = vec![mk("a", "main"), mk("b", "main"), mk("c", "a")];
        assert_eq!(list_order(&records), vec![(0, 0), (2, 1), (1, 0)]);
        let row = list_row(&records[0], 0, true, 80, false);
        assert_eq!(row[0], "❯ ● done · Explore · d · 2 tool uses · 1s");
    }

    #[test]
    fn narrow_list_rows_keep_the_description() {
        let record = SubagentRecord {
            id: "a".into(),
            agent_type: "general-purpose".into(),
            description: "Audit error handling paths".into(),
            model: "m".into(),
            parent_id: "main".into(),
            status: "interrupted".into(),
            started_at: String::new(),
            duration_ms: 41_500,
            turns: 1,
            tool_calls: 12,
            thinking: String::new(),
            report: String::new(),
            entries: Vec::new(),
            prompt: String::new(),
            session_dir: String::new(),
        };
        let wide = list_row(&record, 0, false, 100, false);
        assert_eq!(wide[0], "  ● interrupted · general-purpose · Audit error handling paths · 12 tool uses · 41s");
        let mid = list_row(&record, 0, false, 60, false);
        assert!(mid[0].contains("Audit error handling paths"), "{}", mid[0]);
        assert!(theme::visible_width(&mid[0]) <= 60);
        let narrow = list_row(&record, 0, false, 40, false);
        assert!(theme::visible_width(&narrow[0]) <= 40, "{}", narrow[0]);
        assert!(narrow[0].contains("Audit error"), "{}", narrow[0]);
    }
}
