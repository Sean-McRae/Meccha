//! Lossless, citable history. Every message an agent appends is already
//! kept verbatim in its session log (`<session>.jsonl` for a main session,
//! `transcript.jsonl` for a subagent). This module makes that log
//! addressable: message `n` (1-based, counting message records in file
//! order) of a session is `h:<session8>:<n>`, and a tool call's result is
//! also reachable as `call:<tool_use_id>`. Summaries and cleared-output
//! stubs cite these ids, and the read-only `History` tool greps and shows
//! the exact bytes.
//!
//! The index of a log (offset and length of each message record, its tool
//! ids and a content hash) is built incrementally: logs are append-only,
//! so a lookup reads only the bytes appended since the last one.

use crate::provider::{Block, Message};
use crate::sessions::SessionRecord;
use std::collections::HashMap;
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One message record of a log.
#[derive(Clone, Debug)]
pub struct Entry {
    pub n: u64,
    pub offset: u64,
    pub len: u32,
    pub ts: String,
    pub role: String,
    /// Tool ids in the message (calls in an assistant message, results in
    /// a user message).
    pub ids: Vec<String>,
    /// Content hash of the message, to find a live copy of it.
    pub hash: String,
    /// Carries a failed tool result.
    pub failed: bool,
    /// The user's own words (not only tool results or harness blocks).
    pub user_text: bool,
}

#[derive(Default)]
struct LogIndex {
    scanned: u64,
    entries: Vec<Entry>,
    /// Tool id → (entry index of the call, tool name).
    calls: HashMap<String, (usize, String)>,
    /// Tool id → entry index of its result.
    results: HashMap<String, usize>,
    /// Message hash → entry index (latest).
    hashes: HashMap<String, usize>,
}

static INDEX: Mutex<Option<HashMap<PathBuf, LogIndex>>> = Mutex::new(None);

const MESSAGE_PREFIX: &str = "{\"type\":\"message\"";

/// Hash of a message as the log stores it.
pub fn message_hash(message: &Message) -> String {
    super::content_hash(serde_json::to_string(message).unwrap_or_default().as_bytes())
}

/// First eight letters or digits of a session id: the `<session8>` of ids.
pub fn session8(session: &str) -> String {
    super::episodes::short_session(session)
}

fn is_user_text(message: &Message) -> bool {
    message.person_said().is_some()
}

fn refresh(path: &Path, index: &mut LogIndex) {
    let Ok(meta) = std::fs::metadata(path) else {
        *index = LogIndex::default();
        return;
    };
    if meta.len() < index.scanned {
        *index = LogIndex::default();
    }
    if meta.len() == index.scanned {
        return;
    }
    let Ok(mut file) = std::fs::File::open(path) else { return };
    if file.seek(SeekFrom::Start(index.scanned)).is_err() {
        return;
    }
    let mut reader = std::io::BufReader::new(file);
    let mut offset = index.scanned;
    let mut line = String::new();
    loop {
        line.clear();
        let Ok(read) = reader.read_line(&mut line) else { break };
        if read == 0 || !line.ends_with('\n') {
            // A line still being written is read next time.
            break;
        }
        let start = offset;
        offset += read as u64;
        if !line.starts_with(MESSAGE_PREFIX) {
            continue;
        }
        let Ok(SessionRecord::Message { message, timestamp }) = serde_json::from_str::<SessionRecord>(line.trim_end()) else { continue };
        let at = index.entries.len();
        let mut ids = Vec::new();
        let mut failed = false;
        for block in &message.content {
            match block {
                Block::ToolUse { id, name, .. } => {
                    index.calls.insert(id.clone(), (at, name.clone()));
                    ids.push(id.clone());
                }
                Block::ToolResult { tool_use_id, is_error, .. } => {
                    index.results.insert(tool_use_id.clone(), at);
                    ids.push(tool_use_id.clone());
                    failed |= *is_error;
                }
                _ => {}
            }
        }
        let hash = message_hash(&message);
        index.hashes.insert(hash.clone(), at);
        index.entries.push(Entry {
            n: at as u64 + 1,
            offset: start,
            len: read as u32,
            ts: timestamp,
            role: message.role.clone(),
            ids,
            hash,
            failed,
            user_text: is_user_text(&message),
        });
    }
    index.scanned = offset;
}

fn with_index<T>(path: &Path, f: impl FnOnce(&LogIndex) -> T) -> T {
    let mut guard = INDEX.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    let index = map.entry(path.to_path_buf()).or_default();
    refresh(path, index);
    f(index)
}

/// Every entry of a log (cloned; for listings and tests).
pub fn entries(path: &Path) -> Vec<Entry> {
    with_index(path, |i| i.entries.clone())
}

/// The ordinal of the log message `message` is a copy of: by a tool id it
/// carries, else by its content hash.
pub fn ordinal_of(path: &Path, message: &Message) -> Option<u64> {
    with_index(path, |index| {
        for block in &message.content {
            let found = match block {
                Block::ToolResult { tool_use_id, .. } => index.results.get(tool_use_id).copied(),
                Block::ToolUse { id, .. } => index.calls.get(id).map(|(at, _)| *at),
                _ => None,
            };
            if let Some(at) = found {
                return Some(index.entries[at].n);
            }
        }
        index.hashes.get(&message_hash(message)).map(|at| index.entries[*at].n)
    })
}

/// Read message `n` of a log.
pub fn read_message(path: &Path, n: u64) -> Option<(Entry, Message)> {
    let entry = with_index(path, |i| i.entries.get(n.checked_sub(1)? as usize).cloned())?;
    let message = read_entry(&mut std::fs::File::open(path).ok()?, &entry)?;
    Some((entry, message))
}

fn read_entry(log: &mut std::fs::File, entry: &Entry) -> Option<Message> {
    log.seek(SeekFrom::Start(entry.offset)).ok()?;
    let mut buf = vec![0u8; entry.len as usize];
    log.read_exact(&mut buf).ok()?;
    match serde_json::from_slice::<SessionRecord>(&buf).ok()? {
        SessionRecord::Message { message, .. } => Some(message),
        _ => None,
    }
}

/// The entry holding a tool call's result (or, without one, the call).
pub fn find_call(path: &Path, tool_use_id: &str) -> Option<(u64, String)> {
    with_index(path, |index| {
        let name = index.calls.get(tool_use_id).map(|(_, n)| n.clone()).unwrap_or_default();
        let at = index.results.get(tool_use_id).copied().or_else(|| index.calls.get(tool_use_id).map(|(at, _)| *at))?;
        Some((index.entries[at].n, name))
    })
}

/// What a call returned, whole, as the log has it.
pub fn result_of(path: &Path, tool_use_id: &str) -> Option<String> {
    let (n, _) = find_call(path, tool_use_id)?;
    read_message(path, n)?.1.content.into_iter().find_map(|block| match block {
        Block::ToolResult { tool_use_id: id, content, .. } if id == tool_use_id => Some(content),
        _ => None,
    })
}

/// The tool name behind a tool id in a log.
pub fn tool_name(path: &Path, tool_use_id: &str) -> Option<String> {
    with_index(path, |index| index.calls.get(tool_use_id).map(|(_, n)| n.clone()))
}

/// Which log messages a stretch of live history is: the range and the
/// ones carrying failed tool results or the user's own words.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Covered {
    pub from: u64,
    pub to: u64,
    pub failures: Vec<u64>,
    pub user: Vec<u64>,
}

pub fn coverage_of(path: &Path, messages: &[Message]) -> Option<Covered> {
    let mut found: Vec<u64> = Vec::new();
    for message in messages.iter().filter(|m| !crate::compaction::is_summary(m)) {
        if let Some(n) = ordinal_of(path, message) {
            found.push(n);
        }
    }
    let (from, to) = (*found.iter().min()?, *found.iter().max()?);
    let list = entries(path);
    let pick = |f: &dyn Fn(&Entry) -> bool| -> Vec<u64> { list.iter().filter(|e| e.n >= from && e.n <= to && f(e)).map(|e| e.n).collect() };
    Some(Covered { from, to, failures: pick(&|e| e.failed), user: pick(&|e| e.user_text) })
}

/// The episode text for a compaction whose bytes stay in the log: what it
/// covers, the user's requests and the calls made, compactly.
pub fn compaction_digest(number: usize, session8: &str, covered: &Covered, prefix: &[Message]) -> String {
    let mut out = format!(
        "compaction {number}: messages h:{session8}:{}–{} are summarized; their exact text stays in the session log (History show/grep).",
        covered.from, covered.to
    );
    let requests = crate::compaction::user_requests(prefix);
    if !requests.is_empty() {
        out.push_str("\nUser requests:");
        for request in requests.iter().rev().take(12).rev() {
            out.push_str(&format!("\n- {}", one_line(request, 300)));
        }
    }
    let mut calls: Vec<String> = Vec::new();
    for message in prefix {
        for block in &message.content {
            if let Block::ToolUse { name, input, .. } = block {
                let brief = crate::compaction::call_brief(name, input);
                if !calls.contains(&brief) {
                    calls.push(brief);
                }
            }
        }
    }
    if !calls.is_empty() {
        out.push_str(&format!("\nCalls ({}):", calls.len()));
        let mut used = 0;
        for call in calls.iter().rev() {
            used += call.len();
            if used > 6_000 {
                out.push_str("\n- …");
                break;
            }
            out.push_str(&format!("\n- {call}"));
        }
    }
    if !covered.failures.is_empty() {
        let ids: Vec<String> = covered.failures.iter().rev().take(20).map(|n| format!("h:{session8}:{n}")).collect();
        out.push_str(&format!("\nFailed results: {}", ids.join(", ")));
    }
    out
}

// ───────────────────────────── where logs are ─────────────────────────────

/// A session log: its path and the session id it belongs to.
#[derive(Clone, Debug, PartialEq)]
pub struct Log {
    pub path: PathBuf,
    pub session: String,
}

/// The log an agent writes: `<session>.jsonl` beside its `<session>.files`
/// directory for a main session, `transcript.jsonl` inside it otherwise.
pub fn log_path(session_dir: &Path) -> PathBuf {
    if session_dir.extension().is_some_and(|e| e == "files") {
        let main = session_dir.with_extension("jsonl");
        if main.is_file() {
            return main;
        }
    }
    session_dir.join(crate::sessions::SUBAGENT_LOG)
}

/// The directory holding this project's main session logs, from an
/// agent's session directory (a subagent's sits below its parent's).
pub fn project_logs_dir(session_dir: &Path) -> Option<PathBuf> {
    session_dir
        .ancestors()
        .find(|d| d.extension().is_some_and(|e| e == "files"))
        .and_then(|d| d.parent())
        .map(Path::to_path_buf)
}

/// Every log of this project: main sessions (newest first) and their
/// subagents' transcripts, plus the current agent's own log.
pub fn project_logs(session_dir: &Path, session_id: &str) -> Vec<Log> {
    let mut out = Vec::new();
    let own = log_path(session_dir);
    if own.is_file() {
        out.push(Log { path: own.clone(), session: session_id.to_string() });
    }
    let Some(dir) = project_logs_dir(session_dir) else { return out };
    let mut mains: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
                .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
                .collect()
        })
        .unwrap_or_default();
    mains.sort_by_key(|m| std::cmp::Reverse(m.0));
    for (_, path) in mains {
        let session = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        if path != own {
            out.push(Log { path: path.clone(), session: session.clone() });
        }
        let subagents = path.with_extension("files").join("subagents");
        for entry in walkdir::WalkDir::new(&subagents).max_depth(6).into_iter().flatten() {
            if entry.file_name() == crate::sessions::SUBAGENT_LOG && entry.path() != own {
                let id = entry.path().parent().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                out.push(Log { path: entry.path().to_path_buf(), session: id });
            }
        }
    }
    out
}

/// A parsed history id.
#[derive(Clone, Debug, PartialEq)]
pub enum Id {
    /// `h:<session8>:<n>`
    Message { session8: String, n: u64 },
    /// `h:<session8>:<a>-<b>` (or `–`)
    Range { session8: String, from: u64, to: u64 },
    /// `call:<tool_use_id>`
    Call(String),
}

pub fn parse_id(raw: &str) -> Option<Id> {
    let raw = raw.trim();
    if let Some(id) = raw.strip_prefix("call:") {
        return (!id.is_empty()).then(|| Id::Call(id.to_string()));
    }
    let rest = raw.strip_prefix("h:")?;
    let (session8, n) = rest.rsplit_once(':')?;
    if let Some((a, b)) = n.split_once(['-', '–']) {
        let (from, to) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        return Some(Id::Range { session8: session8.to_string(), from, to });
    }
    Some(Id::Message { session8: session8.to_string(), n: n.trim().parse().ok()? })
}

fn log_for(logs: &[Log], session8_id: &str) -> Option<Log> {
    logs.iter().find(|l| session8(&l.session) == session8_id).cloned()
}

// ───────────────────────────── rendering ─────────────────────────────

/// One block of a message as searchable, showable text.
fn block_body(block: &Block) -> Option<std::borrow::Cow<'_, str>> {
    match block {
        Block::Text { text } => Some(text.into()),
        Block::ToolUse { id, name, input } => Some(format!("{name} {input} [{id}]").into()),
        Block::ToolResult { content, .. } => Some(content.into()),
        Block::Image { source, .. } => Some(source.into()),
        Block::Thinking { .. } => None,
    }
}

/// What a block is, and whether its text is third-party data.
fn block_label(path: &Path, block: &Block) -> (String, bool) {
    match block {
        Block::Text { .. } => ("text".to_string(), false),
        Block::ToolUse { name, input, .. } => (format!("call {}", crate::compaction::call_brief(name, input)), false),
        Block::ToolResult { tool_use_id, is_error, .. } => {
            let tool = tool_name(path, tool_use_id).unwrap_or_default();
            let untrusted = crate::evidence::untrusted_tool(&tool) || crate::mcp::McpManager::is_mcp_tool(&tool);
            let label = format!("{} of {} [call:{tool_use_id}]", if *is_error { "failed result" } else { "result" }, if tool.is_empty() { "a tool" } else { &tool });
            (label, untrusted)
        }
        Block::Image { .. } => ("image".to_string(), false),
        Block::Thinking { .. } => ("thinking".to_string(), false),
    }
}

fn date(ts: &str) -> &str {
    ts.get(..16).unwrap_or(ts)
}

/// `h:<s8>:<n>` of the entry.
pub fn id_of(session: &str, n: u64) -> String {
    format!("h:{}:{n}", session8(session))
}

/// Show one message (all blocks, or the block of `only_call`) with a
/// character window.
pub fn show(log: &Log, n: u64, only_call: Option<&str>, offset: usize, limit: usize) -> Option<String> {
    let (entry, message) = read_message(&log.path, n)?;
    let mut body = String::new();
    let mut untrusted = false;
    for block in &message.content {
        if let Some(call) = only_call {
            let mine = matches!(block, Block::ToolResult { tool_use_id, .. } | Block::ToolUse { id: tool_use_id, .. } if tool_use_id == call);
            if !mine {
                continue;
            }
        }
        let Some(text) = block_body(block) else { continue };
        let (label, third_party) = block_label(&log.path, block);
        untrusted |= third_party;
        body.push_str(&format!("[{label}]\n{text}\n\n"));
    }
    let total = body.chars().count();
    let shown: String = body.chars().skip(offset).take(limit).collect();
    let mut out = format!("{} · {} · {} · {} chars\n\n", id_of(&log.session, n), entry.role, date(&entry.ts), crate::tools::thousands(total));
    if untrusted {
        out.push_str(&super::quote_untrusted(shown.trim_end()));
    } else {
        out.push_str(shown.trim_end());
    }
    if offset + limit < total {
        out.push_str(&format!(
            "\n\n[Meccha: showing chars {}–{} of {}; use offset={} for more. To read long stretches, delegate to a subagent with History so only findings come back]",
            crate::tools::thousands(offset + 1),
            crate::tools::thousands(offset + shown.chars().count()),
            crate::tools::thousands(total),
            offset + limit
        ));
    }
    Some(out)
}

fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    crate::tools::truncate_text(&flat, max).replace('\n', " ")
}

/// One line per message in a range.
pub fn show_range(log: &Log, from: u64, to: u64) -> String {
    let to = to.min(from + 199);
    let mut out = format!("Messages {}–{to} of session {} (one line each; History(action=\"show\", id=…) for one in full):\n", id_of(&log.session, from), session8(&log.session));
    for n in from..=to {
        let Some((entry, message)) = read_message(&log.path, n) else { break };
        let brief: Vec<String> = message
            .content
            .iter()
            .filter_map(|b| Some((block_body(b)?, block_label(&log.path, b))))
            .map(|(text, (label, untrusted))| if untrusted { format!("{label}: (untrusted data)") } else { format!("{label}: {}", one_line(&text, 140)) })
            .collect();
        out.push_str(&format!("- h:{}:{n} {} {}: {}\n", session8(&log.session), date(&entry.ts), entry.role, brief.join(" | ")));
    }
    out.push_str("\nTo read the whole range in detail, delegate it to a subagent with History access: the main context should get findings, not the full log.");
    out
}

/// A compaction's coverage, from the episode log.
#[derive(Clone, Debug)]
pub struct Coverage {
    pub session8: String,
    pub from: u64,
    pub to: u64,
    pub number: u64,
    pub event: String,
}

pub fn coverages(cwd: &Path) -> Vec<Coverage> {
    super::episodes::read_all(&super::project_root(cwd))
        .into_iter()
        .filter(|e| e.kind == "compaction")
        .filter_map(|e| {
            let covers = e.data.get("covers")?;
            Some(Coverage {
                session8: covers.get("session")?.as_str()?.to_string(),
                from: covers.get("from")?.as_u64()?,
                to: covers.get("to")?.as_u64()?,
                number: e.data.get("compaction").and_then(|n| n.as_u64()).unwrap_or(0),
                event: e.id.clone(),
            })
        })
        .collect()
}

pub struct GrepOptions<'a> {
    pub pattern: &'a regex::Regex,
    pub since: Option<&'a str>,
    pub until: Option<&'a str>,
    pub offset: usize,
    pub limit: usize,
}

/// Regex over every message of `logs` (text, tool inputs and outputs), one
/// hit per matching line, grouped by the compaction that covers it.
pub fn grep(logs: &[Log], coverage: &[Coverage], opts: &GrepOptions<'_>) -> String {
    struct Hit {
        group: String,
        line: String,
    }
    let mut hits: Vec<Hit> = Vec::new();
    let mut searched = 0usize;
    for log in logs {
        let s8 = session8(&log.session);
        let list = entries(&log.path);
        let mut file = std::fs::File::open(&log.path).ok();
        for entry in list {
            if opts.since.is_some_and(|s| entry.ts.as_str() < s) || opts.until.is_some_and(|u| entry.ts.as_str() > u) {
                continue;
            }
            searched += 1;
            let Some(message) = file.as_mut().and_then(|f| read_entry(f, &entry)) else { continue };
            for block in &message.content {
                let Some(text) = block_body(block) else { continue };
                for line in text.lines() {
                    if !opts.pattern.is_match(line) {
                        continue;
                    }
                    let group = coverage
                        .iter()
                        .find(|c| c.session8 == s8 && entry.n >= c.from && entry.n <= c.to)
                        .map(|c| format!("Summarized by compaction {} of session {s8} (ep:{}, covers h:{s8}:{}–{})", c.number, c.event, c.from, c.to))
                        .unwrap_or_else(|| format!("Session {s8}, not compacted"));
                    let (label, untrusted) = block_label(&log.path, block);
                    let shown = if untrusted { "(untrusted data; show it to read)".to_string() } else { one_line(line, 200) };
                    hits.push(Hit { group, line: format!("- h:{s8}:{} · {} · {label} · {shown}", entry.n, date(&entry.ts)) });
                    // One hit per block is enough to find it.
                    break;
                }
            }
        }
    }
    if hits.is_empty() {
        return format!("No messages match /{}/ ({searched} messages searched). Try a looser pattern, another session (session=\"all\"), or MemorySearch.", opts.pattern.as_str());
    }
    let total = hits.len();
    let page: Vec<&Hit> = hits.iter().skip(opts.offset).take(opts.limit).collect();
    let mut out = format!(
        "{total} message{} match /{}/ ({searched} searched). History(action=\"show\", id=…) opens one.\n",
        if total == 1 { "" } else { "s" },
        opts.pattern.as_str()
    );
    let mut group = String::new();
    for hit in &page {
        if hit.group != group {
            group = hit.group.clone();
            out.push_str(&format!("\n{group}:\n"));
        }
        out.push_str(&hit.line);
        out.push('\n');
    }
    if opts.offset + page.len() < total {
        out.push_str(&format!(
            "\n[Meccha: showing matches {}–{} of {total}; use offset={} for more, or narrow it with since or a tighter pattern]",
            opts.offset + 1,
            opts.offset + page.len(),
            opts.offset + page.len()
        ));
    }
    out.trim_end().to_string()
}

/// This project's sessions: id, title, last change, message count.
pub fn sessions(logs: &[Log]) -> String {
    let mut out = String::from("Sessions of this project (newest first; cite messages as h:<session>:<n>):\n");
    let mut count = 0;
    for log in logs.iter().filter(|l| l.path.file_name().is_some_and(|n| n != crate::sessions::SUBAGENT_LOG)).take(50) {
        let mut title = String::new();
        if let Ok(file) = std::fs::File::open(&log.path) {
            for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
                if let Ok(SessionRecord::Title { title: t }) = serde_json::from_str::<SessionRecord>(&line) {
                    title = t;
                }
                if title.is_empty() && line.starts_with("{\"type\":\"meta\"") {
                    if let Ok(SessionRecord::Meta { meta }) = serde_json::from_str::<SessionRecord>(&line) {
                        title = meta.title.unwrap_or_default();
                    }
                }
            }
        }
        let list = entries(&log.path);
        let last = list.last().map(|e| date(&e.ts).to_string()).unwrap_or_default();
        out.push_str(&format!(
            "- {} · {} · {} messages · {}\n",
            session8(&log.session),
            last,
            list.len(),
            if title.is_empty() { "untitled".to_string() } else { one_line(&title, 80) }
        ));
        count += 1;
    }
    if count == 0 {
        return "No saved sessions for this project yet.".to_string();
    }
    out.trim_end().to_string()
}

// ───────────────────────────── the tool ─────────────────────────────

pub fn tool_def() -> crate::provider::ToolDef {
    crate::provider::ToolDef::new(
        "History",
        "Exact messages of this project's sessions, never summarized: h:<session>:<n> is message n, call:<id> a tool result. grep (regex; since, until), show (an id or h:<s>:<a>-<b>), sessions.",
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["grep", "show", "sessions"]},
                "pattern": {"type": "string"},
                "id": {"type": "string"},
                "session": {"type": "string", "description": "current, all, or an id prefix"},
                "offset": {"type": "integer"},
                "limit": {"type": "integer"}
            },
            "required": ["action"]
        }),
    )
}

pub fn history_tool(ctx: &crate::tools::ToolContext, input: &serde_json::Value) -> crate::tools::ToolOutcome {
    use crate::tools::ToolOutcome;
    if ctx.judges_alone() {
        return ToolOutcome::ok("You judge this for yourself: the conversations in which others worked on it are not shown to you. Look at the thing itself; what the person said about it is in your brief, and MemorySearch finds more of it.");
    }
    let s = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let n = |k: &str| input.get(k).and_then(|v| v.as_u64()).map(|v| v as usize);
    let logs = project_logs(&ctx.session_dir, &ctx.session_id);
    match s("action").as_str() {
        "sessions" => ToolOutcome::ok(sessions(&logs)),
        "show" => {
            let raw = s("id");
            let Some(id) = parse_id(&raw) else {
                return ToolOutcome::err("History show needs an id: h:<session>:<n>, h:<session>:<a>-<b>, or call:<tool_use_id> (as cited in summaries and cleared outputs).");
            };
            let limit = n("limit").unwrap_or_else(|| ctx.runtime.inline_output_limit()).max(200);
            let offset = n("offset").unwrap_or(0);
            let found = match &id {
                Id::Call(call) => logs.iter().find_map(|log| find_call(&log.path, call).and_then(|(n, _)| show(log, n, Some(call), offset, limit))),
                Id::Message { session8, n } => log_for(&logs, session8).and_then(|log| show(&log, *n, None, offset, limit)),
                Id::Range { session8, from, to } => log_for(&logs, session8).map(|log| show_range(&log, *from, *to)),
            };
            match found {
                Some(text) => ToolOutcome::ok(text),
                None => ToolOutcome::err(format!("No message {raw} in this project's session logs. History(action=\"sessions\") lists them; History(action=\"grep\", pattern=…) finds a message.")),
            }
        }
        "grep" => {
            let pattern = s("pattern");
            if pattern.is_empty() {
                return ToolOutcome::err("History grep needs a 'pattern' (a regular expression).");
            }
            let insensitive = !pattern.chars().any(|c| c.is_uppercase());
            let regex = match regex::RegexBuilder::new(&pattern).case_insensitive(insensitive).size_limit(1 << 22).build() {
                Ok(r) => r,
                Err(err) => return ToolOutcome::err(format!("Invalid pattern: {err}. Escape special characters with \\ (e.g. \\( or \\.).")),
            };
            let scope = s("session");
            let chosen: Vec<Log> = match scope.as_str() {
                "" | "current" => logs.iter().take(1).cloned().collect(),
                "all" => logs.clone(),
                prefix => logs.iter().filter(|l| l.session.starts_with(prefix) || session8(&l.session).starts_with(prefix)).cloned().collect(),
            };
            if chosen.is_empty() {
                return ToolOutcome::err(format!("No session log matches '{scope}'. History(action=\"sessions\") lists them."));
            }
            let (since, until) = (s("since"), s("until"));
            let until = if until.len() == 10 { format!("{until}T23:59:59Z") } else { until };
            let opts = GrepOptions {
                pattern: &regex,
                since: Some(since.as_str()).filter(|v| !v.is_empty()),
                until: Some(until.as_str()).filter(|v| !v.is_empty()),
                offset: n("offset").unwrap_or(0),
                limit: n("limit").unwrap_or(30).clamp(1, 200),
            };
            ToolOutcome::ok(grep(&chosen, &coverages(&ctx.cwd), &opts))
        }
        "" => ToolOutcome::err("History needs an 'action': grep, show or sessions."),
        other => ToolOutcome::err(format!("Unknown History action '{other}'; use grep, show or sessions.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write_log(path: &Path, messages: &[Message]) {
        for m in messages {
            crate::sessions::append_log_record(path, &SessionRecord::Message { message: m.clone(), timestamp: "2026-12-01T10:00:00Z".into() }).unwrap();
        }
    }

    #[test]
    fn ids_resolve_to_exact_bytes_incrementally() {
        let dir = tempfile::tempdir().unwrap();
        let session_dir = dir.path().join("projects/p/abcdef12-3456.files");
        std::fs::create_dir_all(&session_dir).unwrap();
        let log = session_dir.with_extension("jsonl");
        let out = "error[E0432]: unresolved import `foo::bar`\n".repeat(50);
        let messages = vec![
            Message::user_text("fix the build"),
            Message::assistant_blocks(vec![Block::ToolUse { id: "t1".into(), name: "Bash".into(), input: json!({"command": "cargo build"}) }]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: "t1".into(), content: out.clone(), is_error: true }]),
        ];
        write_log(&log, &messages);
        assert_eq!(log_path(&session_dir), log);
        assert_eq!(ordinal_of(&log, &messages[2]), Some(3));
        assert_eq!(ordinal_of(&log, &messages[0]), Some(1));
        let (_, back) = read_message(&log, 3).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), serde_json::to_string(&messages[2]).unwrap());
        // Appending later is picked up without a rescan.
        write_log(&log, &[Message::assistant_text("done")]);
        assert_eq!(entries(&log).len(), 4);
        assert!(entries(&log)[2].failed && entries(&log)[0].user_text);
        let logs = project_logs(&session_dir, "abcdef12-3456");
        assert_eq!(logs.len(), 1);
        let shown = show(&logs[0], 3, Some("t1"), 0, 100_000).unwrap();
        assert!(shown.contains(&out.trim_end().to_string()), "{shown}");
        assert_eq!(find_call(&log, "t1"), Some((3, "Bash".to_string())));
        let regex = regex::Regex::new("E0432").unwrap();
        let cover = vec![Coverage { session8: "abcdef12".into(), from: 1, to: 3, number: 1, event: "x-1".into() }];
        let hits = grep(&logs, &cover, &GrepOptions { pattern: &regex, since: None, until: None, offset: 0, limit: 10 });
        assert!(hits.contains("Summarized by compaction 1 of session abcdef12") && hits.contains("- h:abcdef12:3"), "{hits}");
        assert_eq!(parse_id("h:abcdef12:2-3"), Some(Id::Range { session8: "abcdef12".into(), from: 2, to: 3 }));
        assert!(show_range(&logs[0], 1, 4).contains("h:abcdef12:4"));
        assert!(sessions(&logs).contains("abcdef12 · 2026-12-01T10:00 · 4 messages"), "{}", sessions(&logs));
    }
}
