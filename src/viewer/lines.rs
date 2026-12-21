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
}

/// A block of a session, in order.
#[derive(Clone, Debug)]
pub enum Event {
    /// A user turn typed by a person (or the prompt given to a subagent).
    User(String),
    /// Context injected into the user role (reminders, hook context, steering).
    Meta(String),
    Thinking(String),
    /// Assistant prose (markdown).
    Text(String),
    Tool(ToolCall),
    Notice(String),
    /// A labelled report (the final answer of a subagent), markdown.
    Report(String),
}

fn is_meta_text(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with('<') && !t.starts_with("<<")
}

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

/// Convert stored messages into ordered session events.
pub fn events_from_messages(messages: &[Message]) -> Vec<Event> {
    let mut events: Vec<Event> = Vec::new();
    let mut tool_index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for message in messages {
        let assistant = message.role == "assistant";
        for block in &message.content {
            match block {
                Block::Text { text } => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    if assistant {
                        events.push(Event::Text(text.clone()));
                    } else if is_meta_text(text) {
                        events.push(Event::Meta(text.clone()));
                    } else {
                        events.push(Event::User(text.clone()));
                    }
                }
                Block::Thinking { thinking, .. } => {
                    if !thinking.trim().is_empty() {
                        events.push(Event::Thinking(thinking.clone()));
                    }
                }
                Block::ToolUse { id, name, input } => {
                    tool_index.insert(id.clone(), events.len());
                    events.push(Event::Tool(ToolCall {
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
                        tool_index.get(tool_use_id).and_then(|i| events.get_mut(*i))
                    {
                        if call.name == "Agent" {
                            call.subagent_id = agent_id_in(content);
                        }
                        call.result = Some(content.clone());
                        call.is_error = *is_error;
                    }
                }
            }
        }
    }
    events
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

/// Friendly header verb for a tool, Claude Code style.
pub fn tool_verb(name: &str, input: &Value) -> String {
    match name {
        "Edit" | "MultiEdit" | "NotebookEdit" => "Update".to_string(),
        "Write" => "Write".to_string(),
        "Grep" | "Glob" => "Search".to_string(),
        "WebFetch" => "Fetch".to_string(),
        "WebSearch" => "Web Search".to_string(),
        "Agent" => {
            let kind = input.get("subagent_type").and_then(|v| v.as_str()).unwrap_or("");
            if kind.is_empty() || kind == "general-purpose" {
                "Task".to_string()
            } else {
                kind.to_string()
            }
        }
        other => other.to_string(),
    }
}

fn str_field<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| input.get(*k).and_then(|v| v.as_str()))
}

/// Full (untruncated) header target for a tool call, and the input keys it
/// already shows.
pub fn tool_target(call: &ToolCall, cwd: &Path) -> (String, Vec<&'static str>) {
    let input = &call.input;
    let path = |p: &str| theme::display_path(p, cwd);
    let found = match call.name.as_str() {
        "Bash" => str_field(input, &["command"]).map(|c| (c.to_string(), vec!["command"])),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            str_field(input, &["file_path", "notebook_path", "path"])
                .map(|p| (path(p), vec!["file_path", "notebook_path", "path"]))
        }
        "Grep" | "Glob" => str_field(input, &["pattern"]).map(|pat| {
            let mut t = format!("pattern: \"{pat}\"");
            if let Some(p) = str_field(input, &["path"]) {
                t.push_str(&format!(", path: \"{}\"", path(p)));
            }
            (t, vec!["pattern", "path"])
        }),
        "WebFetch" => str_field(input, &["url"]).map(|u| (u.to_string(), vec!["url"])),
        "WebSearch" => str_field(input, &["query"]).map(|q| (q.to_string(), vec!["query"])),
        "Agent" => str_field(input, &["description"])
            .map(|d| (d.to_string(), vec!["description", "subagent_type"])),
        "Skill" => str_field(input, &["skill"]).map(|s| (s.to_string(), vec!["skill"])),
        "TodoWrite" => Some((String::new(), Vec::new())),
        _ => None,
    };
    match found {
        Some(found) => found,
        None => {
            // Unknown tool: show the single string argument if there is one.
            let strings: Vec<(&String, &str)> = input
                .as_object()
                .map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|s| (k, s))).collect())
                .unwrap_or_default();
            if strings.len() == 1 && strings[0].1.len() <= 160 && !strings[0].1.contains('\n') {
                (strings[0].1.to_string(), Vec::new())
            } else if input.is_null() || input.as_object().map(|o| o.is_empty()).unwrap_or(false) {
                (call.target_hint.clone(), Vec::new())
            } else {
                (String::new(), Vec::new())
            }
        }
    }
}

/// Render options shared by every builder.
#[derive(Clone)]
pub struct RenderCtx<'a> {
    pub width: usize,
    pub color: bool,
    pub cwd: &'a Path,
    pub subagents: &'a [SubagentRecord],
}

/// Lines shown above the result for inputs the header does not cover.
fn input_detail(call: &ToolCall, shown: &[&str], ctx: &RenderCtx) -> Vec<String> {
    let color = ctx.color;
    let width = ctx.width;
    let mut out = Vec::new();
    let detail_pad = "    ";
    // Edit results already carry a unified diff; show it once, there.
    let result_has_diff = call.result.as_deref().map(|r| r.contains("\n@@")).unwrap_or(false);
    if result_has_diff && matches!(call.name.as_str(), "Edit" | "MultiEdit") {
        return out;
    }
    match call.name.as_str() {
        "Edit" => {
            let old = str_field(&call.input, &["old_string"]).unwrap_or("");
            let new = str_field(&call.input, &["new_string"]).unwrap_or("");
            out.extend(diff_lines(old, new, width, color));
            return out;
        }
        "MultiEdit" => {
            if let Some(edits) = call.input.get("edits").and_then(|v| v.as_array()) {
                for (i, edit) in edits.iter().enumerate() {
                    if i > 0 {
                        out.push(format!("{detail_pad}{}", theme::paint_hex(theme::SUBTLE, "...", color)));
                    }
                    let old = str_field(edit, &["old_string"]).unwrap_or("");
                    let new = str_field(edit, &["new_string"]).unwrap_or("");
                    out.extend(diff_lines(old, new, width, color));
                }
            }
            return out;
        }
        "Write" => {
            let content = str_field(&call.input, &["content"]).unwrap_or("");
            let lines: Vec<&str> = content.lines().collect();
            let gutter = lines.len().to_string().len().max(2);
            for (i, line) in lines.iter().enumerate() {
                let num = theme::paint_hex(theme::SUBTLE, &format!("{:>gutter$} ", i + 1), color);
                let first = format!("{detail_pad}{num}");
                let cont = format!("{detail_pad}{}", " ".repeat(gutter + 1));
                out.extend(prefixed(&first, &cont, &theme::paint_hex(theme::INACTIVE, &sanitize(line), color), width));
            }
            return out;
        }
        "Agent" => {
            if let Some(prompt) = str_field(&call.input, &["prompt"]) {
                for line in markdown(prompt, width.saturating_sub(4), false) {
                    out.push(format!("{detail_pad}{}", theme::paint_hex(theme::MUTED, &line, color)));
                }
            }
            return out;
        }
        "TodoWrite" => {
            if let Some(todos) = call.input.get("todos").and_then(|v| v.as_array()) {
                for todo in todos {
                    let status = str_field(todo, &["status"]).unwrap_or("pending");
                    let text = str_field(todo, &["content", "subject"]).unwrap_or("");
                    let (mark, styled) = match status {
                        "completed" => (glyph::TODO_DONE, theme::paint_hex(theme::MUTED, text, color)),
                        "in_progress" => (glyph::TODO_ACTIVE, theme::paint_bold(theme::TEXT, text, color)),
                        _ => (glyph::TODO_OPEN, text.to_string()),
                    };
                    out.extend(prefixed(&format!("{detail_pad}{mark} "), &format!("{detail_pad}  "), &styled, width));
                }
            }
            return out;
        }
        _ => {}
    }
    if let Some(object) = call.input.as_object() {
        for (key, value) in object {
            if shown.contains(&key.as_str()) || value.is_null() {
                continue;
            }
            if call.name == "Bash" && key == "description" {
                continue;
            }
            let rendered = match value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let label = theme::paint_hex(theme::MUTED, &format!("{key}: "), color);
            let body = theme::paint_hex(theme::INACTIVE, &sanitize(&rendered), color);
            out.extend(prefixed(&format!("{detail_pad}{label}"), &format!("{detail_pad}  "), &body, width));
        }
    }
    out
}

/// A compact -/+ diff of an edit, with colored signs and text.
pub fn diff_lines(old: &str, new: &str, width: usize, color: bool) -> Vec<String> {
    let diff = similar::TextDiff::from_lines(old, new);
    let mut out = Vec::new();
    for change in diff.iter_all_changes() {
        let text = sanitize(change.value().trim_end_matches('\n'));
        let (sign, hex) = match change.tag() {
            similar::ChangeTag::Delete => ("-", theme::ERROR),
            similar::ChangeTag::Insert => ("+", theme::SUCCESS),
            similar::ChangeTag::Equal => (" ", theme::INACTIVE),
        };
        let first = format!("    {} ", theme::paint_hex(hex, sign, color));
        out.extend(prefixed(&first, "      ", &theme::paint_hex(hex, &text, color), width));
    }
    out
}

/// How many result lines stay visible when a long result is collapsed.
pub const COLLAPSED_LINES: usize = 8;
/// Results longer than this start collapsed in the main transcript.
pub const AUTO_COLLAPSE_OVER: usize = 40;

/// Result lines of a tool call under `⎿`. Returns the lines and whether the
/// result is long enough to be collapsible.
fn result_lines(call: &ToolCall, collapsed: bool, ctx: &RenderCtx) -> (Vec<String>, bool) {
    let color = ctx.color;
    let width = ctx.width;
    let connector_hex = if call.is_error { theme::ERROR } else { theme::SUBTLE };
    let first = format!("  {}  ", theme::paint_hex(connector_hex, glyph::RESULT, color));
    let rest = "     ";
    let mut out = Vec::new();
    let Some(result) = &call.result else {
        out.push(format!("{first}{}", theme::paint_hex(theme::MUTED, "No result recorded", color)));
        return (out, false);
    };
    let mut first_used = false;
    if call.name == "Agent" {
        if let Some(record) = call
            .subagent_id
            .as_ref()
            .and_then(|id| ctx.subagents.iter().find(|r| &r.id == id))
        {
            let status = match record.status.as_str() {
                "done" => "Done",
                "error" => "Failed",
                "interrupted" => "Interrupted",
                _ => "Running",
            };
            let summary = format!(
                "{status} ({} tool use{} · {})",
                record.tool_calls,
                if record.tool_calls == 1 { "" } else { "s" },
                theme::format_duration(record.duration_ms)
            );
            out.push(format!("{first}{}", theme::paint_hex(theme::MUTED, &summary, color)));
            first_used = true;
        }
    }
    let shown = if call.name == "Agent" { strip_agent_hint(result) } else { result.trim_end() };
    let body: Vec<String> = if call.name == "Agent" && !call.is_error {
        markdown(shown, width.saturating_sub(5), color)
    } else {
        let is_edit = matches!(call.name.as_str(), "Edit" | "MultiEdit" | "Write" | "NotebookEdit");
        let clean = sanitize(shown);
        let mut lines = Vec::new();
        for line in clean.lines() {
            let hex = if call.is_error {
                theme::ERROR
            } else if !is_edit {
                theme::TEXT
            } else if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
                theme::MUTED
            } else if line.starts_with('+') {
                theme::SUCCESS
            } else if line.starts_with('-') {
                theme::ERROR
            } else {
                theme::TEXT
            };
            for part in wrap_styled(line, width.saturating_sub(5).max(8)) {
                lines.push(theme::paint_hex(hex, &part, color));
            }
        }
        lines
    };
    if body.is_empty() || shown.trim().is_empty() {
        if !first_used {
            out.push(format!("{first}{}", theme::paint_hex(theme::MUTED, "(no output)", color)));
        }
        return (out, false);
    }
    let collapsible = body.len() > COLLAPSED_LINES + 2;
    let take = if collapsible && collapsed { COLLAPSED_LINES } else { body.len() };
    for (i, line) in body.iter().take(take).enumerate() {
        let prefix = if i == 0 && !first_used { first.as_str() } else { rest };
        out.push(format!("{prefix}{line}"));
    }
    if collapsible && collapsed {
        out.push(format!(
            "{rest}{}",
            theme::paint_hex(
                theme::MUTED,
                &format!("{} +{} lines (enter to expand)", glyph::ELLIPSIS, body.len() - take),
                color
            )
        ));
    }
    (out, collapsible)
}

/// Header + input detail + result for one tool call.
pub fn tool_block(call: &ToolCall, collapsed: bool, ctx: &RenderCtx) -> (Vec<String>, bool) {
    let color = ctx.color;
    let bullet_hex = match (&call.result, call.is_error) {
        (None, _) => theme::MUTED,
        (Some(_), true) => theme::ERROR,
        (Some(_), false) => theme::SUCCESS,
    };
    let verb = tool_verb(&call.name, &call.input);
    let (target, shown) = tool_target(call, ctx.cwd);
    let target = sanitize(&target).replace('\n', " ⏎ ");
    let mut header = theme::paint_bold(theme::TEXT, &verb, color);
    if !target.is_empty() {
        header.push_str(&theme::paint_hex(theme::TEXT, &format!("({target})"), color));
    }
    let bullet = format!("{} ", theme::paint_hex(bullet_hex, glyph::BULLET, color));
    let mut out = prefixed(&bullet, "  ", &header, ctx.width);
    let detail = input_detail(call, &shown, ctx);
    let (result, collapsible) = result_lines(call, collapsed, ctx);
    let detail_long = detail.len() > COLLAPSED_LINES + 2;
    if collapsed && detail_long {
        out.extend(detail.iter().take(COLLAPSED_LINES).cloned());
        out.push(format!(
            "    {}",
            theme::paint_hex(
                theme::MUTED,
                &format!("{} +{} lines (enter to expand)", glyph::ELLIPSIS, detail.len() - COLLAPSED_LINES),
                color
            )
        ));
    } else {
        out.extend(detail);
    }
    out.extend(result);
    (out, collapsible || detail_long)
}

// ── Other blocks ────────────────────────────────────────────────────────────

pub fn user_block(text: &str, ctx: &RenderCtx) -> Vec<String> {
    let first = format!("{} ", theme::paint_hex(theme::MUTED, glyph::USER, ctx.color));
    let body = theme::paint_hex(theme::TEXT, sanitize(text).trim(), ctx.color);
    prefixed(&first, "  ", &body, ctx.width)
}

pub fn meta_block(text: &str, collapsed: bool, ctx: &RenderCtx) -> (Vec<String>, bool) {
    let clean = sanitize(text);
    let lines: Vec<&str> = clean.trim().lines().collect();
    let first_line = lines.first().copied().unwrap_or("");
    let label = theme::paint_hex(
        theme::MUTED,
        &format!("{} Context {}", glyph::DOT, theme::truncate_visible(first_line.trim(), ctx.width.saturating_sub(16))),
        ctx.color,
    );
    let mut out = vec![label];
    let collapsible = lines.len() > 1 || theme::str_width(first_line) > ctx.width.saturating_sub(16);
    if collapsed {
        if collapsible {
            out.push(format!(
                "  {}",
                theme::paint_hex(theme::MUTED, &format!("{} +{} lines (enter to expand)", glyph::ELLIPSIS, lines.len()), ctx.color)
            ));
        }
    } else {
        for line in lines {
            for part in wrap_styled(line, ctx.width.saturating_sub(2).max(8)) {
                out.push(format!("  {}", theme::paint_hex(theme::MUTED, &part, ctx.color)));
            }
        }
    }
    (out, collapsible)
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
    let meta = format!(
        "{} · {}",
        plural(record.tool_calls, "tool use"),
        theme::format_duration(record_duration(record))
    );
    let lead_w = 2 + indent.len() + 2;
    let fixed = theme::str_width(&record.status)
        + theme::str_width(&record.agent_type)
        + theme::str_width(&meta)
        + 9;
    let desc_room = width.saturating_sub(lead_w + fixed).max(8);
    let desc = theme::truncate_visible(&sanitize(&record.description).replace('\n', " "), desc_room);
    let type_style = if selected { theme::paint_bold(theme::TEXT, &record.agent_type, color) } else { theme::paint_hex(theme::TEXT, &record.agent_type, color) };
    let row = format!(
        "{pointer} {indent}{} {}{sep}{}{sep}{}{sep}{}",
        theme::paint_hex(hex, glyph::BULLET, color),
        theme::paint_hex(theme::MUTED, &record.status, color),
        type_style,
        theme::paint_hex(theme::TEXT, &desc, color),
        theme::paint_hex(theme::MUTED, &meta, color),
    );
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
        theme::format_duration(record_duration(record)),
        if record.turns > 0 { plural(record.turns, "turn") } else { String::new() },
        plural(record.tool_calls, "tool use"),
    ];
    if !started.is_empty() {
        facts.push(started);
    }
    facts.retain(|f| !f.is_empty());
    let mut out = prefixed("", "", &theme::paint_bold(theme::TEXT, &sanitize(&record.description), color), width);
    out.extend(prefixed("", "", &theme::paint_hex(theme::MUTED, &facts.join(" · "), color), width));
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
    fn edit_tool_renders_update_with_diff() {
        let call = ToolCall {
            name: "Edit".into(),
            input: json!({"file_path": "/w/src/a.rs", "old_string": "let x = 1;\n", "new_string": "let x = 2;\n"}),
            result: Some("Updated".into()),
            ..ToolCall::default()
        };
        let (lines, _) = tool_block(&call, false, &ctx(60));
        assert_eq!(lines[0], "● Update(src/a.rs)");
        assert!(lines.iter().any(|l| l.trim_start().starts_with("- let x = 1;")));
        assert!(lines.iter().any(|l| l.trim_start().starts_with("+ let x = 2;")));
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
        assert_eq!(row[0], "❯ ● done · Explore · d · 2 tool uses · 1.0s");
    }
}
