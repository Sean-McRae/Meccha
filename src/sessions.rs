//! Persistent session transcripts (JSONL) with continue, resume, fork, listing,
//! and Markdown export.

use crate::config::config_dir;
use crate::context::encode_project_dir;
use crate::provider::{Block, Message};
use anyhow::{anyhow, Context as _, Result};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) mod held;
pub mod whole;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub cwd: String,
    pub created_at: String,
    pub updated_at: String,
    pub model: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    /// The Meccha that began it. Those that kept no record of what the person
    /// agreed to (`security::agreed`) did not say.
    #[serde(default)]
    pub version: String,
}

/// Whether a session in this config folder says which Meccha began it.
pub(crate) fn any_with_a_version(config_dir: &Path) -> bool {
    use std::io::BufRead as _;
    let folders = fs::read_dir(config_dir.join("projects")).into_iter().flatten().flatten();
    let logs = folders.filter_map(|f| fs::read_dir(f.path()).ok()).flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl"));
    logs.into_iter().any(|log| {
        let mut first = String::new();
        let read = fs::File::open(log).and_then(|f| std::io::BufReader::new(f).read_line(&mut first));
        read.is_ok() && matches!(serde_json::from_str(&first), Ok(SessionRecord::Meta { meta }) if !meta.version.is_empty())
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SessionRecord {
    #[serde(rename = "meta")]
    Meta { meta: SessionMeta },
    #[serde(rename = "message")]
    Message {
        message: Message,
        timestamp: String,
    },
    #[serde(rename = "title")]
    Title { title: String },
    #[serde(rename = "summary")]
    Summary { summary: String },
    /// Full replacement history written after compaction or other rewrites.
    #[serde(rename = "snapshot")]
    Snapshot { messages: Vec<Message> },
    /// What a finished call of a batch returned, while others of the batch
    /// still run. The message with all of them follows and replaces these.
    #[serde(rename = "result")]
    Result { blocks: Vec<Block> },
    /// A piece of a reply still being written, or (`over`) the first piece
    /// of another try at it. The message with the whole of it follows.
    #[serde(rename = "piece")]
    Piece {
        text: String,
        #[serde(default)]
        over: bool,
    },
    /// The reply up to and with a call that begins to run while the rest of
    /// it is still being written. The message with the whole of it follows.
    #[serde(rename = "begun")]
    Begun { blocks: Vec<Block> },
    /// The person cleared the chat's short-term memory: everything above
    /// stays to be read, and the model begins with nothing of it.
    #[serde(rename = "cleared")]
    Cleared { at: String },
}

/// What a log holds of a step its process did not live to finish.
#[derive(Default)]
struct Unfinished {
    results: Vec<Block>,
    reply: String,
    begun: Vec<Block>,
}

/// Ends a reply that was cut off because the process ended.
pub const REPLY_CUT: &str = "[The reply stops here: the session ended while it was being written.]";

/// Ends a reply the person stopped.
pub const REPLY_STOPPED: &str = "[The user stopped this reply here.]";

impl Unfinished {
    fn is_empty(&self) -> bool {
        self.results.is_empty() && self.reply.is_empty() && self.begun.is_empty()
    }

    fn note(&mut self, record: SessionRecord) {
        match record {
            SessionRecord::Result { blocks } => self.results.extend(blocks),
            SessionRecord::Begun { blocks } => self.begun = blocks,
            SessionRecord::Piece { text, over } => {
                if over {
                    self.reply.clear();
                }
                self.reply.push_str(&text);
            }
            _ => {}
        }
    }

    /// Put it at the end of `messages`, ahead of `next` (the message the log
    /// goes on with), unless that one holds it already.
    fn settle(&mut self, messages: &mut Vec<Message>, next: Option<&mut Message>) {
        if self.is_empty() {
            return;
        }
        let Unfinished { mut results, reply, begun } = std::mem::take(self);
        let ids = |m: &Message| -> Vec<String> {
            m.content.iter().filter_map(|b| match b {
                Block::ToolUse { id, .. } | Block::ToolResult { tool_use_id: id, .. } => Some(id.clone()),
                _ => None,
            }).collect()
        };
        if next.as_ref().is_some_and(|m| m.role == "assistant") {
            // Results of calls that ran before this message was whole: the
            // one that holds them is still to come.
            if !begun.is_empty() {
                self.results = results;
            }
            return;
        }
        // Calls that ran while their reply was still being written: it is
        // known what was called, so nothing of it is done a second time.
        if !begun.is_empty() && next.is_none() && messages.last().is_some_and(|m| m.role == "user") {
            messages.push(Message::assistant_blocks(begun));
        }
        let open = messages.last().filter(|m| m.role == "assistant").map(ids).unwrap_or_default();
        let known = next.as_ref().map(|m| ids(m)).unwrap_or_default();
        // A picture stays with the result it belongs to.
        let mut wanted = false;
        results.retain(|b| {
            if let Block::ToolResult { tool_use_id, .. } = b {
                wanted = open.contains(tool_use_id) && !known.contains(tool_use_id);
            }
            wanted
        });
        if !results.is_empty() {
            match next {
                Some(next) => {
                    results.append(&mut next.content);
                    next.content = results;
                }
                None => messages.push(Message::user_blocks(results)),
            }
        } else if !reply.trim().is_empty() && messages.last().is_some_and(|m| m.role == "user") {
            messages.push(Message::assistant_text(format!("{}\n\n{REPLY_CUT}", reply.trim_end())));
        }
    }
}

/// Collects a reply while it is written and puts it in the log every so
/// often, so that what had been said is there after any kind of end.
pub struct ReplyLog {
    path: PathBuf,
    unsaved: String,
    over: bool,
    saved: std::time::Instant,
    /// Itself, for the save that comes when no more words do.
    me: std::sync::Weak<std::sync::Mutex<ReplyLog>>,
    due: bool,
}

/// Every reply being written now, for the exit signal.
static REPLIES: std::sync::Mutex<Vec<std::sync::Weak<std::sync::Mutex<ReplyLog>>>> = std::sync::Mutex::new(Vec::new());
const REPLY_SAVED_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

impl ReplyLog {
    pub fn start(path: PathBuf) -> std::sync::Arc<std::sync::Mutex<Self>> {
        let log = std::sync::Arc::new_cyclic(|me| std::sync::Mutex::new(Self { path, unsaved: String::new(), over: false, saved: std::time::Instant::now(), me: me.clone(), due: false }));
        let mut all = REPLIES.lock().unwrap_or_else(|p| p.into_inner());
        all.retain(|one| one.strong_count() > 0);
        all.push(std::sync::Arc::downgrade(&log));
        log
    }

    pub fn push(&mut self, text: &str) {
        self.unsaved.push_str(text);
        let since = self.saved.elapsed();
        if since >= REPLY_SAVED_EVERY {
            self.save();
        } else if !self.due {
            // The model may fall silent now: what stands on the screen is in
            // the log all the same, as long as this reply is being written.
            let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
            self.due = true;
            let me = self.me.clone();
            runtime.spawn(async move {
                tokio::time::sleep(REPLY_SAVED_EVERY.saturating_sub(since)).await;
                if let Some(log) = me.upgrade() {
                    let mut log = log.lock().unwrap_or_else(|p| p.into_inner());
                    log.due = false;
                    log.save();
                }
            });
        }
    }

    /// The reply starts over: another try.
    pub fn restart(&mut self) {
        self.unsaved.clear();
        self.over = true;
    }

    pub(crate) fn save(&mut self) {
        self.saved = std::time::Instant::now();
        if self.unsaved.is_empty() && !self.over {
            return;
        }
        // Not on a full disk, where the next message says so.
        let _ = append_log_record(&self.path, &SessionRecord::Piece { text: std::mem::take(&mut self.unsaved), over: std::mem::take(&mut self.over) });
    }
}

/// Save what every reply being written has so far (Meccha is ending).
pub fn save_replies() {
    let all = std::mem::take(&mut *REPLIES.lock().unwrap_or_else(|p| p.into_inner()));
    for log in all.iter().filter_map(std::sync::Weak::upgrade) {
        log.lock().unwrap_or_else(|p| p.into_inner()).save();
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub cwd: String,
    pub title: String,
    pub updated_at: String,
    pub message_count: usize,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub path: String,
    /// The start of the last reply, on one line; none when the session
    /// ended before the model had answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reply: Option<String>,
    /// It ends in the middle of a turn: stopped, cut off, or still running
    /// somewhere.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unfinished: bool,
    /// Another process works in it now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub working: bool,
}

#[derive(Clone, Debug)]
pub struct SessionStore {
    pub meta: SessionMeta,
    pub path: PathBuf,
    /// Set when a loaded history stopped mid-turn (the process died or the
    /// turn was cut off): the next turn tells the model it is resuming.
    pub resumed_mid_turn: bool,
    /// How many messages at the end of a loaded history are not in the log:
    /// what was found out about the step it stopped in.
    pub not_logged: usize,
}

pub fn sessions_root() -> PathBuf {
    config_dir().join("projects")
}

/// Whether any session of this user, in any project, was written to within
/// the last `window`: someone (or something they started) is using Meccha.
pub fn active_within(window: std::time::Duration) -> bool {
    let logs = |dir: PathBuf| fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"));
    fs::read_dir(sessions_root())
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|project| logs(project.path()))
        .filter_map(|log| log.metadata().ok()?.modified().ok())
        // A time in the future (a clock that moved) counts as recent.
        .any(|t| t.elapsed().map(|age| age < window).unwrap_or(true))
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn validate_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(anyhow!(
            "invalid session id '{id}': use letters, digits, '-' and '_' only"
        ));
    }
    Ok(())
}

pub fn project_sessions_dir(cwd: &Path) -> PathBuf {
    sessions_root().join(encode_project_dir(cwd))
}

/// The files folder of session `id`, whatever project it belongs to.
pub fn files_dir_of(id: &str) -> Option<PathBuf> {
    validate_id(id).ok()?;
    fs::read_dir(sessions_root()).ok()?.flatten().map(|e| e.path().join(format!("{id}.files"))).find(|p| p.is_dir())
}

pub fn session_file(cwd: &Path, id: &str) -> PathBuf {
    project_sessions_dir(cwd).join(format!("{id}.jsonl"))
}

/// Visit each line of a log, trimmed, with where it begins. Lines are read
/// into one reused buffer; a line that is not UTF-8 is skipped.
fn for_each_line(path: &Path, visit: impl FnMut(u64, &str)) -> Result<()> {
    for_each_line_from(path, 0, visit)
}

/// The same from the line on that begins at `from`.
fn for_each_line_from(path: &Path, from: u64, mut visit: impl FnMut(u64, &str)) -> Result<()> {
    use std::io::{BufRead as _, Seek as _};
    let mut file = fs::File::open(path).with_context(|| format!("reading session {}", path.display()))?;
    file.seek(std::io::SeekFrom::Start(from)).with_context(|| format!("reading session {}", path.display()))?;
    let mut reader = std::io::BufReader::with_capacity(1 << 16, file);
    let mut buf = Vec::new();
    let mut at = from;
    loop {
        buf.clear();
        let Ok(read @ 1..) = reader.read_until(b'\n', &mut buf) else { break };
        if let Ok(line) = std::str::from_utf8(&buf) {
            visit(at, line.trim());
        }
        at += read as u64;
    }
    Ok(())
}

/// Where the last snapshot line of a log begins: the history it holds
/// replaced every message before it.
fn last_snapshot_line(path: &Path) -> Result<Option<u64>> {
    let mut last = None;
    for_each_line(path, |at, line| {
        if line.starts_with(SNAPSHOT_PREFIX) {
            last = Some(at);
        }
    })?;
    Ok(last)
}

/// What a log says of its session beside the conversation.
#[derive(Clone, Default)]
struct About {
    meta: Option<SessionMeta>,
    title: Option<String>,
    summary: Option<String>,
}

impl About {
    fn note(&mut self, record: SessionRecord) {
        match record {
            SessionRecord::Meta { meta } => {
                self.meta.get_or_insert(meta);
            }
            SessionRecord::Title { title } => self.title = Some(title),
            SessionRecord::Summary { summary } => self.summary = Some(summary),
            _ => {}
        }
    }
}

/// The last is how many of the messages the log itself holds.
type ParsedSession = (SessionMeta, Vec<Message>, Option<String>, Option<String>, usize);

/// Stream a session log line by line: memory holds one line plus the live
/// history (a compaction snapshot resets it), never the whole file. Messages
/// a later snapshot replaced are never parsed, so loading a long-running
/// session costs its live history, not its whole log: what stands before the
/// last snapshot is gone through once, for the lines about the session.
fn parse_records(path: &Path) -> Result<ParsedSession> {
    let (mut about, mut before) = (About::default(), About::default());
    let mut last = None;
    for_each_line(path, |at, line| {
        if line.starts_with(SNAPSHOT_PREFIX) {
            last = Some(at);
            // All that was found until here stands before it.
            before = about.clone();
        } else if !OF_THE_WORK.iter().any(|kind| line.starts_with(kind)) {
            if let Ok(record) = serde_json::from_str(line) {
                about.note(record);
            }
        }
    })?;
    if let Some(snapshot) = last {
        if let Some(parsed) = parse_records_from(path, Some(snapshot), before)? {
            return Ok(parsed);
        }
        // That snapshot is unreadable (cut off when the process died):
        // read the log in full, so the snapshot before it still counts.
    }
    Ok(parse_records_from(path, None, About::default())?.expect("a full parse never stops early"))
}

/// Parse a session log from the snapshot on that begins at `snapshot`, or all
/// of it. `about` is what stands before. `None` when that snapshot does not
/// parse.
fn parse_records_from(path: &Path, snapshot: Option<u64>, mut about: About) -> Result<Option<ParsedSession>> {
    let mut messages = Vec::new();
    let mut snapshot_unreadable = false;
    let mut unfinished = Unfinished::default();
    for_each_line_from(path, snapshot.unwrap_or(0), |at, line| {
        if line.is_empty() || snapshot_unreadable {
            return;
        }
        let record: SessionRecord = match serde_json::from_str(line) {
            Ok(record) => record,
            Err(_) => {
                snapshot_unreadable = snapshot == Some(at);
                return;
            }
        };
        match record {
            SessionRecord::Message { mut message, .. } => {
                unfinished.settle(&mut messages, Some(&mut message));
                messages.push(message);
            }
            SessionRecord::Snapshot { messages: snapshot } => {
                unfinished = Unfinished::default();
                messages = snapshot;
            }
            SessionRecord::Cleared { .. } => {
                unfinished = Unfinished::default();
                messages.clear();
            }
            beside @ (SessionRecord::Meta { .. } | SessionRecord::Title { .. } | SessionRecord::Summary { .. }) => about.note(beside),
            loose @ (SessionRecord::Result { .. } | SessionRecord::Piece { .. } | SessionRecord::Begun { .. }) => unfinished.note(loose),
        }
    })?;
    if snapshot_unreadable {
        return Ok(None);
    }
    let About { meta, title, summary } = about;
    let mut meta = meta.ok_or_else(|| anyhow!("session {} has no metadata record", path.display()))?;
    if let Some(t) = &title {
        meta.title = Some(t.clone());
    }
    let logged = messages.len();
    unfinished.settle(&mut messages, None);
    Ok(Some((meta, messages, title, summary, logged)))
}

/// The record lines `append_record` writes, serialized from borrowed data
/// (the same JSON as [`SessionRecord`], without copying the history).
#[derive(Serialize)]
#[serde(tag = "type")]
enum RecordRef<'a> {
    #[serde(rename = "message")]
    Message { message: &'a Message, timestamp: String },
    #[serde(rename = "snapshot")]
    Snapshot { messages: &'a [Message] },
}

/// Append a message record to a subagent's log.
pub fn append_log_message(path: &Path, message: &Message) -> Result<()> {
    append_line(path, &RecordRef::Message { message, timestamp: Utc::now().to_rfc3339() })
}

/// The same at a time of its own, for tests.
#[cfg(test)]
pub(crate) fn append_line_at(path: &Path, message: &Message, timestamp: &str) {
    append_line(path, &RecordRef::Message { message, timestamp: timestamp.to_string() }).unwrap();
}

/// Append a snapshot (the whole live history) to a subagent's log.
pub fn append_log_snapshot(path: &Path, messages: &[Message]) -> Result<()> {
    append_line(path, &RecordRef::Snapshot { messages })
}

/// The last line of a log, if it is a short one.
fn last_line(path: &Path) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    const END: u64 = 4096;
    let mut file = fs::File::open(path).ok()?;
    let from = file.metadata().ok()?.len().saturating_sub(END);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut end = Vec::new();
    file.read_to_end(&mut end).ok()?;
    let end = String::from_utf8_lossy(&end).trim_end().to_string();
    match end.rsplit_once('\n') {
        Some((_, last)) => Some(last.to_string()),
        None => (from == 0).then_some(end),
    }
}

/// Whether the model begins with nothing in this session: nothing was said
/// in it, or it was cleared and nothing was said since.
pub(crate) fn begins_empty(path: &Path) -> bool {
    last_line(path).is_none_or(|line| line.is_empty() || line.starts_with(CLEARED_PREFIX) || line.starts_with("{\"type\":\"meta\"")) && path.is_file()
}

/// Whether nothing was said in this session since it was cleared.
pub(crate) fn just_cleared(path: &Path) -> bool {
    last_line(path).is_some_and(|line| line.starts_with(CLEARED_PREFIX))
}

/// The model begins afresh from here. The session keeps its place in the
/// list, for nobody said anything in it.
pub(crate) fn append_cleared(path: &Path) -> Result<()> {
    let used = fs::metadata(path)?.modified()?;
    append_log_record(path, &SessionRecord::Cleared { at: now_iso() })?;
    if let Ok(file) = fs::File::options().append(true).open(path) {
        let _ = file.set_modified(used);
    }
    Ok(())
}

/// The folder a session was begun in.
pub(crate) fn folder_of(path: &Path) -> Option<PathBuf> {
    use std::io::BufRead as _;
    let mut first = String::new();
    std::io::BufReader::new(fs::File::open(path).ok()?).read_line(&mut first).ok()?;
    match serde_json::from_str(first.trim()).ok()? {
        SessionRecord::Meta { meta } => Some(PathBuf::from(meta.cwd)),
        _ => None,
    }
}

/// What a session is called in the list.
pub(crate) fn title_of(path: &Path) -> Option<String> {
    scan_session(path).ok()?.title
}

/// One record as one line, in one write, torn-line safe like
/// [`append_log_record`] (`durable::append_line`).
fn append_line(path: &Path, record: &impl Serialize) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Private to the user, with secrets as stand-ins (security, V7/U5).
    ensure_private(path);
    let text = serde_json::to_string(record)?;
    held::adds(path, || {
        crate::durable::append_line(path, &crate::security::secrets::redact_persisted(&text), false)
            .with_context(|| format!("appending to {}", path.display()))
    })
}

/// Append-only message log of a subagent (no metadata record): message and
/// snapshot records, written as the subagent works so a crash loses nothing.
pub const SUBAGENT_LOG: &str = "transcript.jsonl";

/// Append one record as one line, in one write. A line torn by a crash or a
/// full disk is left on its own line, so the next record is never glued to
/// it and lost (`durable::append_line`).
pub fn append_log_record(path: &Path, record: &SessionRecord) -> Result<()> {
    ensure_private(path);
    let line = record_line(record)?;
    held::adds(path, || crate::durable::append_line(path, &line, false).with_context(|| format!("appending to {}", path.display())))
}

/// A transcript is readable by this user only (V7): a new one is created
/// `0600`, and Meccha's own folders above it up to its config dir are made
/// private (never a workspace a log happens to sit in).
fn ensure_private(path: &Path) {
    if path.exists() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut options = fs::OpenOptions::new();
    meccha_sys::fs::private(options.create(true).append(true));
    if options.open(path).is_err() {
        return;
    }
    crate::security::paths::make_private(path);
    let config = crate::config::config_dir();
    for dir in path.ancestors().skip(1).take_while(|d| d.starts_with(&config) && *d != config.as_path()) {
        crate::security::paths::make_private(dir);
    }
}

/// One transcript line, with secrets replaced by their stand-ins (U5).
fn record_line(record: &SessionRecord) -> Result<String> {
    let line = serde_json::to_string(record)?;
    if !crate::security::settings().redact_on() {
        return Ok(line);
    }
    if matches!(crate::security::secrets::redact_persisted(&line), std::borrow::Cow::Borrowed(_)) {
        return Ok(line);
    }
    let value: serde_json::Value = serde_json::from_str(&line)?;
    let redacted = crate::security::secrets::redact_value(&value);
    // Back through the type, so the line keeps its field order (readers
    // scan for `{"type":"message"` prefixes).
    Ok(serde_json::from_value::<SessionRecord>(redacted.clone())
        .ok()
        .and_then(|r| serde_json::to_string(&r).ok())
        .unwrap_or_else(|| redacted.to_string()))
}

/// The live history in a message log (streamed; a snapshot resets it), with
/// calls that never got a result closed.
pub fn read_message_log(path: &Path) -> Result<Vec<Message>> {
    let read = |snapshot: Option<u64>| -> Result<Option<Vec<Message>>> {
        let mut messages = Vec::new();
        let mut unfinished = Unfinished::default();
        let mut snapshot_unreadable = false;
        for_each_line_from(path, snapshot.unwrap_or(0), |at, line| {
            if snapshot_unreadable {
                return;
            }
            match serde_json::from_str::<SessionRecord>(line) {
                Ok(SessionRecord::Message { mut message, .. }) => {
                    unfinished.settle(&mut messages, Some(&mut message));
                    messages.push(message);
                }
                Ok(SessionRecord::Snapshot { messages: snapshot }) => {
                    unfinished = Unfinished::default();
                    messages = snapshot;
                }
                Ok(other) => unfinished.note(other),
                Err(_) => snapshot_unreadable = snapshot == Some(at),
            }
        })?;
        unfinished.settle(&mut messages, None);
        Ok((!snapshot_unreadable).then_some(messages))
    };
    let mut messages = match last_snapshot_line(path)? {
        Some(at) => match read(Some(at))? {
            Some(messages) => messages,
            None => read(None)?.unwrap_or_default(),
        },
        None => read(None)?.unwrap_or_default(),
    };
    close_dangling_tool_calls(&mut messages);
    if let Some(dir) = path.parent() {
        tell_commands(&mut messages, dir);
    }
    Ok(messages)
}

/// What a session listing needs, without deserializing every message: a
/// weeks-long session log can be gigabytes.
struct SessionScan {
    meta: SessionMeta,
    title: Option<String>,
    /// Of one that was cleared and has nothing new, those there are to read.
    message_count: usize,
    last_reply: Option<String>,
    unfinished: bool,
    cleared: bool,
}

const MESSAGE_PREFIX: &str = "{\"type\":\"message\"";
const SNAPSHOT_PREFIX: &str = "{\"type\":\"snapshot\"";
const CLEARED_PREFIX: &str = "{\"type\":\"cleared\"";
/// Lines that say nothing of the session itself.
const OF_THE_WORK: &[&str] = &[MESSAGE_PREFIX, "{\"type\":\"result\"", "{\"type\":\"piece\"", "{\"type\":\"begun\""];

fn scan_session(path: &Path) -> Result<SessionScan> {
    let mut meta: Option<SessionMeta> = None;
    let mut title: Option<String> = None;
    let mut derived: Option<String> = None;
    // Messages since the last snapshot, and that snapshot's line: only the
    // last one decides the count, so earlier ones are never parsed.
    let mut count = 0usize;
    let mut snapshot: Option<String> = None;
    let mut every_snapshot_counted = None;
    // The newest message, parsed once at the end.
    let mut newest = String::new();
    // Something of a step stands behind it whose message never came.
    let mut loose = false;
    let (mut spoken, mut cleared) = (0usize, false);
    for_each_line(path, |_, line| {
        if line.starts_with(MESSAGE_PREFIX) {
            count += 1;
            spoken += 1;
            (loose, cleared) = (false, false);
            newest.clear();
            newest.push_str(line);
            if derived.is_none() && line.contains("\"role\":\"user\"") {
                if let Ok(SessionRecord::Message { message, .. }) = serde_json::from_str(line) {
                    let t = derive_title(std::slice::from_ref(&message));
                    if t != "Untitled session" {
                        derived = Some(t);
                    }
                }
            }
            return;
        }
        if line.starts_with(SNAPSHOT_PREFIX) {
            snapshot = Some(line.to_string());
            count = 0;
            loose = false;
            return;
        }
        if line.starts_with(CLEARED_PREFIX) {
            snapshot = None;
            count = 0;
            (loose, cleared) = (false, true);
            return;
        }
        match serde_json::from_str::<SessionRecord>(line) {
            Ok(SessionRecord::Meta { meta: m }) if meta.is_none() => meta = Some(m),
            Ok(SessionRecord::Title { title: t }) => title = Some(t),
            Ok(SessionRecord::Result { .. } | SessionRecord::Begun { .. } | SessionRecord::Piece { .. }) => loose = true,
            _ => {}
        }
    })?;
    if let Some(line) = snapshot {
        match snapshot_len(&line) {
            Some(len) => count += len,
            // Unreadable (cut off): count as the full scan would, where an
            // unreadable snapshot changes nothing.
            None => every_snapshot_counted = Some(count_messages_in_full(path)?),
        }
    }
    let count = if cleared { spoken } else { every_snapshot_counted.unwrap_or(count) };
    let meta = meta.ok_or_else(|| anyhow!("session {} has no metadata record", path.display()))?;
    let title = title.or_else(|| meta.title.clone()).or(derived);
    let unfinished = !cleared && (loose || stops_mid_turn(&newest));
    Ok(SessionScan { meta, title, message_count: count, last_reply: closing_reply(&newest), unfinished, cleared })
}

/// Whether nothing answered this newest message, or it is a step whose
/// results never came (as [`ended_mid_turn`] finds it in a loaded history), or
/// a reply cut short.
fn stops_mid_turn(line: &str) -> bool {
    let Ok(SessionRecord::Message { message, .. }) = serde_json::from_str(line) else { return false };
    message.role == "user"
        || message.content.iter().any(|b| matches!(b, Block::ToolUse { .. }))
        || [REPLY_CUT, REPLY_STOPPED].iter().any(|end| message.text().trim_end().ends_with(end))
}

/// The reply a session ended on: its newest message, when that is the
/// model's and not a step that was still under way.
fn closing_reply(line: &str) -> Option<String> {
    let Ok(SessionRecord::Message { message, .. }) = serde_json::from_str(line) else { return None };
    if message.role != "assistant" || message.content.iter().any(|b| matches!(b, Block::ToolUse { .. })) {
        return None;
    }
    let text = message.text();
    if crate::last_word::stands(&text) {
        return None;
    }
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
    (!line.is_empty()).then_some(line)
}

/// How many messages a snapshot line holds, without building them.
fn snapshot_len(line: &str) -> Option<usize> {
    #[derive(Deserialize)]
    struct Snapshot {
        messages: Vec<serde::de::IgnoredAny>,
    }
    serde_json::from_str::<Snapshot>(line).ok().map(|s| s.messages.len())
}

/// The live message count with every snapshot read in order (a snapshot
/// that does not parse leaves the count as it was).
fn count_messages_in_full(path: &Path) -> Result<usize> {
    let mut count = 0usize;
    for_each_line(path, |_, line| {
        if line.starts_with(MESSAGE_PREFIX) {
            count += 1;
        } else if line.starts_with(SNAPSHOT_PREFIX) {
            if let Some(len) = snapshot_len(line) {
                count = len;
            }
        } else if line.starts_with(CLEARED_PREFIX) {
            count = 0;
        }
    })?;
    Ok(count)
}

fn derive_title(messages: &[Message]) -> String {
    for message in messages {
        if message.role == "user" {
            if let Some(text) = message.prompt_shown() {
                let trimmed = text.trim();
                let line = trimmed.lines().next().unwrap_or("").trim();
                let mut title: String = line.chars().take(80).collect();
                if line.chars().count() > 80 {
                    title.push('…');
                }
                return title;
            }
        }
    }
    "Untitled session".to_string()
}

impl SessionStore {
    pub fn create(
        cwd: &Path,
        model: &str,
        id: Option<String>,
        title: Option<String>,
        parent_id: Option<String>,
    ) -> Result<Self> {
        let id = match id {
            Some(id) => {
                validate_id(&id)?;
                id
            }
            None => uuid::Uuid::new_v4().to_string(),
        };
        let now = now_iso();
        let meta = SessionMeta {
            id: id.clone(),
            cwd: cwd.to_string_lossy().to_string(),
            created_at: now.clone(),
            updated_at: now,
            model: model.to_string(),
            title,
            parent_id,
            summary: None,
            version: crate::config::VERSION.to_string(),
        };
        let path = session_file(cwd, &id);
        append_log_record(&path, &SessionRecord::Meta { meta: meta.clone() })
            .with_context(|| format!("creating session {}", path.display()))?;
        held::reads(&path);
        Ok(Self { meta, path, resumed_mid_turn: false, not_logged: 0 })
    }

    pub fn open(cwd: &Path, id: &str) -> Result<(Self, Vec<Message>)> {
        validate_id(id)?;
        let mut candidate = session_file(cwd, id);
        if !candidate.is_file() {
            // Cross-directory lookup: scan projects/*/<id>.jsonl.
            let mut found = None;
            if let Ok(entries) = fs::read_dir(sessions_root()) {
                for entry in entries.flatten() {
                    let p = entry.path().join(format!("{id}.jsonl"));
                    if p.is_file() {
                        found = Some(p);
                        break;
                    }
                }
            }
            candidate = found.ok_or_else(|| anyhow!("session '{id}' was not found"))?;
        }
        held::reads(&candidate);
        let (meta, messages, _, _, logged) = parse_records(&candidate)?;
        Ok(Self::loaded(meta, candidate, messages, logged))
    }

    /// A session as it goes on from its log: the step it stopped in closed.
    fn loaded(meta: SessionMeta, path: PathBuf, mut messages: Vec<Message>, logged: usize) -> (Self, Vec<Message>) {
        let settled = messages.len() > logged;
        let resumed_mid_turn = ended_mid_turn(&mut messages) || settled;
        tell_commands(&mut messages, &path.with_extension("files"));
        (Self { meta, path, resumed_mid_turn, not_logged: messages.len().saturating_sub(logged) }, messages)
    }

    pub fn latest(cwd: &Path) -> Result<Option<(Self, Vec<Message>)>> {
        let dir = project_sessions_dir(cwd);
        if !dir.is_dir() {
            return Ok(None);
        }
        let mut candidates: Vec<(SystemTime, PathBuf)> = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            candidates.push((modified, path));
        }
        // Newest first; only the chosen session is fully loaded.
        candidates.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, path) in candidates {
            held::reads(&path);
            let Ok((meta, messages, _, _, logged)) = parse_records(&path) else {
                continue;
            };
            // Nothing was ever said in it, unless it was cleared.
            if messages.is_empty() && !scan_session(&path).is_ok_and(|scan| scan.cleared && scan.message_count > 0) {
                continue;
            }
            return Ok(Some(Self::loaded(meta, path, messages, logged)));
        }
        Ok(None)
    }

    pub fn fork_from(&self, cwd: &Path, messages: &[Message], new_id: Option<String>) -> Result<Self> {
        let mut store = Self::create(
            cwd,
            &self.meta.model,
            new_id,
            self.meta.title.clone(),
            Some(self.meta.id.clone()),
        )?;
        for message in messages {
            store.append_message(message)?;
        }
        // Carry the persisted mission/task ledger into the forked session.
        let source_state = self.files_dir().join(crate::harness::STATE_FILE);
        if source_state.is_file() {
            let target_dir = store.files_dir();
            fs::create_dir_all(&target_dir)?;
            let _ = fs::copy(&source_state, target_dir.join(crate::harness::STATE_FILE));
        }
        crate::in_view::Kept::load(&self.files_dir()).save(&store.files_dir());
        // Both work on with the same brain.
        let _ = fs::copy(self.files_dir().join(crate::brain::facts::FILE), store.files_dir().join(crate::brain::facts::FILE));
        Ok(store)
    }

    pub fn append_message(&mut self, message: &Message) -> Result<()> {
        append_line(&self.path, &RecordRef::Message { message, timestamp: now_iso() })
            .with_context(|| format!("opening session {}", self.path.display()))?;
        self.meta.updated_at = now_iso();
        Ok(())
    }

    pub fn set_title(&mut self, title: &str) -> Result<()> {
        let title = title.trim();
        if title.is_empty() {
            return Ok(());
        }
        self.meta.title = Some(title.to_string());
        self.append_record(&SessionRecord::Title {
            title: title.to_string(),
        })
    }

    pub fn set_summary(&mut self, summary: &str) -> Result<()> {
        self.meta.summary = Some(summary.to_string());
        self.append_record(&SessionRecord::Summary {
            summary: summary.to_string(),
        })
    }

    pub fn save_snapshot(&mut self, messages: &[Message]) -> Result<()> {
        self.not_logged = 0;
        append_line(&self.path, &RecordRef::Snapshot { messages })
            .with_context(|| format!("opening session {}", self.path.display()))
    }

    fn append_record(&self, record: &SessionRecord) -> Result<()> {
        append_log_record(&self.path, record)
    }

    /// Remove the file of a session in which nothing was ever said.
    pub fn remove_unused(&self) {
        let small = fs::metadata(&self.path).is_ok_and(|m| m.len() < 64 * 1024);
        let Some(text) = small.then(|| fs::read_to_string(&self.path).ok()).flatten() else { return };
        let used = |line: &str| match serde_json::from_str::<SessionRecord>(line) {
            Ok(SessionRecord::Meta { .. }) => false,
            Ok(SessionRecord::Snapshot { messages }) => !messages.is_empty(),
            _ => true,
        };
        if !text.lines().filter(|line| !line.trim().is_empty()).any(used) && fs::remove_file(&self.path).is_ok() {
            held::forget(&self.path);
            // It stays when something is in it.
            let _ = fs::remove_dir(self.files_dir());
        }
    }

    pub fn files_dir(&self) -> PathBuf {
        self.path.with_extension("files")
    }

    /// The bytes of the session on the disk, with everything in its folder.
    pub fn size(&self) -> u64 {
        let in_it = walkdir::WalkDir::new(self.files_dir()).into_iter().flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file());
        in_it.map(|m| m.len()).sum::<u64>() + fs::metadata(&self.path).map_or(0, |m| m.len())
    }

    /// Why it cannot be deleted now, if something goes on in it that has no
    /// window: a mission that will wake up in it, or a command it started.
    fn goes_on(&self) -> Option<String> {
        let files = self.files_dir();
        let missions = crate::daemon::mission::load_all(&crate::daemon::state_dir());
        if let Some(mission) = missions.iter().find(|m| !m.status.is_finished() && (m.session_id.as_deref() == Some(self.id()) || m.session_dir.as_deref() == Some(files.as_path()))) {
            return Some(format!("a mission goes on in this session. Stop it first: meccha daemon cancel {}", mission.short_id()));
        }
        let job = self.commands().into_iter().find(|job| job.start_time.is_some())?;
        Some(format!("a command this session started still runs (process {}): {}", job.pid, crate::render::sanitize(job.command.lines().next().unwrap_or(""))))
    }

    /// The commands it or a helper started that run on without it.
    fn commands(&self) -> Vec<crate::daemon::jobs::JobRecord> {
        use crate::daemon::jobs;
        let folders = crate::daemon::janitor::copies::with_helpers(&self.files_dir());
        folders.iter().flat_map(|dir| jobs::all(dir)).filter(|job| jobs::state(job) == jobs::JobState::Running).collect()
    }

    /// Why nobody can say whether something has it open, where that is so.
    fn untold(&self, stands: &held::Stands) -> Option<&'static str> {
        match stands {
            held::Stands::Open => None,
            held::Stands::Untold(why) => Some(*why),
            held::Stands::Closed(_) => self.commands().iter().any(|job| job.start_time.is_none()).then_some("an earlier version of Meccha started a command in it that may still run"),
        }
    }

    /// `open`, `closed`, or `unknown` with why nobody can say.
    pub fn stands(&self) -> (&'static str, Option<&'static str>) {
        let stands = held::stands(&self.path);
        match (self.untold(&stands), stands) {
            (Some(why), _) => ("unknown", Some(why)),
            (None, held::Stands::Open) => ("open", None),
            (None, _) => ("closed", None),
        }
    }

    /// Delete the session for good: what was said, its pictures, its helpers'
    /// work and what undoing needs. Nothing goes while something works in it or
    /// has it open. `closed`: the person said it is not, for where nobody else
    /// can say. What it noted in its memory and what was exported stays.
    pub fn delete(self, closed: bool) -> Result<()> {
        // A link would lead out of Meccha's own folder.
        let linked = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink());
        let files = self.files_dir();
        if linked(&self.path) || linked(&files) || self.path.parent().is_some_and(linked) {
            return Err(anyhow!("nothing was deleted: {} is a link to another place", self.path.display()));
        }
        let Some(_working) = held::Working::begin(&self.path) else {
            return Err(anyhow!("nothing was deleted: Meccha works in this session now. Stop it first"));
        };
        let stands = held::stands(&self.path);
        if matches!(stands, held::Stands::Open) || crate::daemon::janitor::copies::held(&files) {
            return Err(anyhow!("nothing was deleted: this session is open in another window. Close it there first"));
        }
        if let Some(why) = self.goes_on() {
            return Err(anyhow!("nothing was deleted: {why}"));
        }
        if let Some(why) = self.untold(&stands).filter(|_| !closed) {
            return Err(anyhow!("nothing was deleted: it cannot be told whether this session is open in another window: {why}. When none has it open, add --closed"));
        }
        // The folder first, in one step: where a file in it is in use, Windows
        // refuses this, and the session is still whole.
        let gone = self.path.with_extension("gone");
        let had = files.is_dir();
        if had {
            fs::rename(&files, &gone).with_context(|| format!("nothing was deleted: {} is in use", files.display()))?;
        }
        if let Err(err) = fs::remove_file(&self.path) {
            if had {
                let _ = fs::rename(&gone, &files);
            }
            return Err(err).with_context(|| format!("nothing was deleted: {}", self.path.display()));
        }
        held::forget(&self.path);
        if had {
            fs::remove_dir_all(&gone).with_context(|| format!("the session is deleted, but not all of its files: {}", gone.display()))?;
        }
        Ok(())
    }

    pub fn id(&self) -> &str {
        &self.meta.id
    }
}

pub fn list_sessions(cwd_filter: Option<&Path>) -> Result<Vec<SessionInfo>> {
    let root = sessions_root();
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut infos: Vec<(SystemTime, SessionInfo)> = Vec::new();
    for project_entry in fs::read_dir(&root)? {
        let project_entry = project_entry?;
        let project_dir = project_entry.path();
        if !project_dir.is_dir() {
            continue;
        }
        if let Some(filter) = cwd_filter {
            if project_dir.file_name().and_then(|s| s.to_str()) != Some(encode_project_dir(filter).as_str()) {
                continue;
            }
        }
        for entry in fs::read_dir(&project_dir)?.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let Ok(SessionScan { meta, title, message_count, last_reply, unfinished, .. }) = scan_session(&path) else {
                continue;
            };
            if message_count == 0 {
                continue;
            }
            let title = title.unwrap_or_else(|| "Untitled session".to_string());
            let updated = DateTime::<Utc>::from(modified)
                .with_timezone(&Local)
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            infos.push((
                modified,
                SessionInfo {
                    id: meta.id,
                    cwd: meta.cwd,
                    title,
                    updated_at: updated,
                    message_count,
                    model: meta.model,
                    parent_id: meta.parent_id,
                    working: held::elsewhere(&path),
                    path: path.to_string_lossy().to_string(),
                    last_reply,
                    unfinished,
                },
            ));
        }
    }
    infos.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(infos.into_iter().map(|(_, info)| info).collect())
}

/// Start and end of a long text. It says that only this copy is short:
/// whoever sums up would take the cut for all there was to see, and call
/// unchecked what came from the rest. `used` are lines that were worked with.
fn in_short(text: &str, max: usize, used: &[String]) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let (head, tail) = (max * 2 / 3, max / 3);
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    let used: String = used.iter().filter(|l| !start.contains(l.as_str()) && !end.contains(l.as_str())).map(|l| format!("{l}\n")).collect();
    let but = if used.is_empty() { "" } else { ", but for these lines" };
    format!("{start}\n[… {} characters are left out of this copy only{but}; the assistant had the whole of it …]\n{used}{end}", count - head - tail)
}

pub fn transcript_for_summary(messages: &[Message]) -> String {
    transcript_with(messages, 1_200, &crate::compaction::matching_lines(messages, messages.len()))
}

/// The transcript with at most `each` characters of a tool result, and of a
/// longer one the lines in `used` (by its call).
pub fn transcript_with(messages: &[Message], each: usize, used: &std::collections::HashMap<String, Vec<String>>) -> String {
    let mut out = String::new();
    // Each result names its call: by the id alone whoever sums up can only
    // match them by their order, and then calls what was found a guess.
    let mut calls = std::collections::HashMap::new();
    for message in messages {
        let role = if message.role == "assistant" { "Assistant" } else { "User" };
        for block in &message.content {
            match block {
                Block::Text { text } => {
                    out.push_str(&format!("{role}: {}\n\n", text.trim()));
                }
                Block::ToolUse { id, name, input } => {
                    calls.insert(id.as_str(), crate::compaction::call_brief(name, input));
                    let compact = serde_json::to_string(input).unwrap_or_default();
                    out.push_str(&format!("{role} tool call {name}: {}\n\n", in_short(&compact, 600, &[])));
                }
                Block::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    out.push_str(&format!("Tool result ({tool_use_id}{}, error={is_error}): {}\n\n", calls.get(tool_use_id.as_str()).map(|c| format!(" of {c}")).unwrap_or_default(), in_short(content, each, used.get(tool_use_id.as_str()).map(Vec::as_slice).unwrap_or_default())));
                }
                Block::Image { source, .. } => {
                    out.push_str(&format!("Image shown to the model: {source}\n\n"));
                }
                Block::Thinking { .. } => {}
            }
        }
    }
    out
}

/// Where `/export` and `meccha sessions export` write by default: outside the
/// project, under the config dir, named by session id and title.
pub fn default_export_path(meta: &SessionMeta) -> PathBuf {
    let id: String = meta.id.chars().take(8).collect();
    let slug: String = meta
        .title
        .as_deref()
        .unwrap_or("")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .take(6)
        .collect::<Vec<_>>()
        .join("-");
    let name = if slug.is_empty() { format!("{id}.md") } else { format!("{id}-{slug}.md") };
    // An incognito session has no folder that stays: to where it works, then.
    if crate::incognito::on() { PathBuf::from(name) } else { config_dir().join("exports").join(name) }
}

/// Lines of a tool result kept in an export before `… +N lines`.
const EXPORT_RESULT_LINES: usize = 20;

/// Markdown of a session that reads like the transcript: user turns as
/// quotes, assistant prose as-is, tool calls as `● Tool(target)` with a short
/// fenced result. Injected context, thinking, and raw JSON are left out, and
/// paths are relative to the session's directory.
pub fn export_markdown(messages: &[Message], meta: Option<&SessionMeta>) -> String {
    use crate::viewer::lines::{events_from_messages, Event};
    let cwd = PathBuf::from(meta.map(|m| m.cwd.as_str()).unwrap_or(""));
    let relative = |text: &str| -> String {
        let root = cwd.display().to_string();
        if root.is_empty() || root == "/" {
            text.to_string()
        } else {
            text.replace(&format!("{root}/"), "").replace(&root, ".")
        }
    };
    let title = meta
        .and_then(|m| m.title.clone())
        .unwrap_or_else(|| derive_title(messages));
    let mut out = format!("# {title}\n\n");
    if let Some(meta) = meta {
        let created = DateTime::parse_from_rfc3339(&meta.created_at)
            .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|_| meta.created_at.clone());
        let id: String = meta.id.chars().take(8).collect();
        out.push_str(&format!(
            "_Meccha session {id} · {} · {created} · {}_\n\n",
            meta.model,
            crate::theme::short_path(Path::new(&meta.cwd))
        ));
    }
    for event in events_from_messages(messages) {
        match event {
            Event::User(text) => {
                for line in text.trim().lines() {
                    out.push_str(if line.trim().is_empty() { ">" } else { "> " });
                    out.push_str(line.trim_end());
                    out.push('\n');
                }
                out.push('\n');
            }
            Event::Text(text) => {
                out.push_str(text.trim());
                out.push_str("\n\n");
            }
            Event::Tool(call) => {
                let (verb, target) = crate::render::tool_verb_target(&call.name, &call.input, &cwd);
                let target = relative(&target).replace('\n', " ");
                if target.is_empty() {
                    out.push_str(&format!("● {verb}\n"));
                } else {
                    out.push_str(&format!("● {verb}({target})\n"));
                }
                // Reads and edits read best as the transcript's one-line
                // summary; everything else keeps a short fenced result.
                let summary = match (call.name.as_str(), &call.result, call.is_error) {
                    ("Read", Some(result), false) => {
                        let n = result.lines().count();
                        Some(format!("Read {n} line{}", if n == 1 { "" } else { "s" }))
                    }
                    ("Edit" | "MultiEdit" | "NotebookEdit", Some(result), false) => {
                        result.lines().next().map(|l| relative(l.trim_end_matches('.')))
                    }
                    _ => None,
                };
                if let Some(summary) = summary {
                    out.push_str(&format!("  ⎿ {summary}\n"));
                } else if let Some(result) = &call.result {
                    let result = relative(crate::viewer::lines::strip_ansi(result).trim_end());
                    let lines: Vec<&str> = result.lines().collect();
                    if !lines.is_empty() {
                        let fence = if result.contains("```") { "~~~" } else { "```" };
                        out.push_str(&format!("\n{fence}{}\n", if call.is_error { " error" } else { "" }));
                        for line in lines.iter().take(EXPORT_RESULT_LINES) {
                            out.push_str(line);
                            out.push('\n');
                        }
                        if lines.len() > EXPORT_RESULT_LINES {
                            out.push_str(&format!("… +{} lines\n", lines.len() - EXPORT_RESULT_LINES));
                        }
                        out.push_str(fence);
                        out.push('\n');
                    }
                }
                out.push('\n');
            }
            Event::Meta(_) | Event::Thinking(_) | Event::Notice(_) | Event::Report(_) => {}
            Event::Compacted => out.push_str("---\n\n_Conversation compacted; the summary continues below._\n\n"),
        }
    }
    format!("{}\n", out.trim_end())
}

/// Repair a loaded history and say whether it stopped mid-turn: a call
/// left without a result, or a last message from the user side (a prompt
/// or tool results the model never answered).
fn ended_mid_turn(messages: &mut Vec<Message>) -> bool {
    let closed = close_dangling_tool_calls(messages);
    closed > 0 || messages.last().map(|m| m.role == "user").unwrap_or(false)
}

/// The result given to a call the session log left unanswered.
pub const DANGLING_RESULT: &str = "This tool call did not finish: the session ended before it returned.";

/// The note that opens the first turn after a session that stopped
/// mid-turn is resumed.
pub const RESUMED_NOTE: &str = "<session_resumed>\nThis session was restored after the previous run stopped mid-task (the process exited, the machine restarted, or the turn was cut off). The persisted mission, todos and tasks are in the <turn_context> block. Each tool result says whether its call finished: one that did is done and needs no second run, one that did not may be half done. Check the real state of those first (files, git status, running processes), then carry on with the open work.\n</session_resumed>";

/// Say of each command that did not finish what is known about it: whether
/// it still runs, and what it had printed.
fn tell_commands(messages: &mut [Message], dir: &Path) {
    let Some([asked, answered]) = messages.last_chunk_mut::<2>().map(|pair| {
        let (a, b) = pair.split_at_mut(1);
        [&mut a[0], &mut b[0]]
    }) else { return };
    let commands: std::collections::HashMap<&str, &str> = asked.content.iter().filter_map(|b| match b {
        Block::ToolUse { id, name, input } if name == "Bash" => Some((id.as_str(), input.get("command")?.as_str()?)),
        _ => None,
    }).collect();
    for block in answered.content.iter_mut() {
        let Block::ToolResult { tool_use_id, content, .. } = block else { continue };
        if let (true, Some(command)) = (content == DANGLING_RESULT, commands.get(tool_use_id.as_str())) {
            content.push_str(&crate::tools::running::what_became_of(dir, command));
        }
    }
}

/// Close tool calls that never got a result (a session killed mid-tool), so
/// the history is valid for the next request. Missing results are added at
/// the start of the following user message, or as a new user message.
/// Returns how many calls were closed.
pub fn close_dangling_tool_calls(messages: &mut Vec<Message>) -> usize {
    let mut closed = 0;
    let mut index = 0;
    while index < messages.len() {
        if messages[index].role != "assistant" {
            index += 1;
            continue;
        }
        let calls: Vec<String> = messages[index]
            .content
            .iter()
            .filter_map(|block| match block {
                Block::ToolUse { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect();
        if calls.is_empty() {
            index += 1;
            continue;
        }
        let answered: Vec<String> = messages
            .get(index + 1)
            .filter(|next| next.role == "user")
            .map(|next| {
                next.content
                    .iter()
                    .filter_map(|block| match block {
                        Block::ToolResult { tool_use_id, .. } => Some(tool_use_id.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let missing: Vec<Block> = calls
            .into_iter()
            .filter(|id| !answered.contains(id))
            .map(|id| Block::ToolResult {
                tool_use_id: id,
                content: DANGLING_RESULT.to_string(),
                is_error: true,
            })
            .collect();
        if !missing.is_empty() {
            closed += missing.len();
            match messages.get_mut(index + 1).filter(|next| next.role == "user") {
                Some(next) => {
                    let mut content = missing;
                    content.append(&mut next.content);
                    next.content = content;
                }
                None => messages.insert(index + 1, Message::user_blocks(missing)),
            }
        }
        index += 1;
    }
    orphan_results_to_text(messages);
    closed
}

/// Results whose call is not in the message just before them: the call's
/// line was lost (a torn write, a damaged log, a history edited elsewhere).
/// Providers reject such a request outright (Anthropic: "unexpected
/// tool_use_id"), and a session that cannot send a request can never
/// continue, so each one becomes plain text carrying what it said, and a
/// message left empty is dropped.
fn orphan_results_to_text(messages: &mut Vec<Message>) {
    const KEEP: usize = 2000;
    let mut index = 0;
    while index < messages.len() {
        if messages[index].role != "user" || !messages[index].content.iter().any(|b| matches!(b, Block::ToolResult { .. })) {
            index += 1;
            continue;
        }
        let calls: Vec<String> = index
            .checked_sub(1)
            .map(|prev| &messages[prev])
            .filter(|prev| prev.role == "assistant")
            .map(|prev| {
                prev.content
                    .iter()
                    .filter_map(|b| match b {
                        Block::ToolUse { id, .. } => Some(id.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut seen: Vec<String> = Vec::new();
        for block in messages[index].content.iter_mut() {
            let Block::ToolResult { tool_use_id, content, .. } = block else { continue };
            // A second result for the same call is as invalid as one for
            // no call at all.
            if calls.contains(tool_use_id) && !seen.contains(tool_use_id) {
                seen.push(tool_use_id.clone());
                continue;
            }
            let shown: String = content.chars().take(KEEP).collect();
            let more = if content.chars().count() > KEEP { "\n[…]" } else { "" };
            *block = Block::Text {
                text: format!("[Output of an earlier tool call whose request is missing from the saved history]\n{shown}{more}"),
            };
        }
        if messages[index].content.is_empty() {
            messages.remove(index);
        } else {
            index += 1;
        }
    }
}

/// Real user prompts (not tool results or injected context) with the time
/// they were sent, in order. Used to group file checkpoints by prompt.
pub fn prompt_timeline(path: &Path) -> Vec<(DateTime<Utc>, String)> {
    use std::io::BufRead as _;
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in std::io::BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        if !line.trim_start().starts_with(MESSAGE_PREFIX) || !line.contains("\"role\":\"user\"") {
            continue;
        }
        let Ok(SessionRecord::Message { message, timestamp }) = serde_json::from_str::<SessionRecord>(line.trim()) else {
            continue;
        };
        if message.role != "user" || message.content.iter().any(|b| matches!(b, Block::ToolResult { .. })) {
            continue;
        }
        // Steering (`<steer>`) belongs to the running turn's prompt.
        let Some(shown) = message.prompt_shown() else { continue };
        if let Ok(time) = DateTime::parse_from_rfc3339(&timestamp) {
            out.push((time.with_timezone(&Utc), shown));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn a_deleted_session_is_gone_with_all_of_its_files() {
        let dir = tempdir().unwrap();
        let make = |id: &str| {
            let mut store = SessionStore::create(dir.path(), "m", Some(id.into()), None, None).unwrap();
            store.append_message(&Message::user_text("one")).unwrap();
            for file in ["pictures/1.png", "subagents/a1/transcript.jsonl"] {
                let file = store.files_dir().join(file);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, [0; 1000]).unwrap();
            }
            store
        };
        let (store, other) = (make("delete-this"), make("delete-not"));
        let (log, files) = (store.path.clone(), store.files_dir());
        assert_eq!(store.size(), 2000 + fs::metadata(&log).unwrap().len());
        store.delete(true).unwrap();
        let left = |name: &str| fs::read_dir(log.parent().unwrap()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(name)).count();
        assert!(!log.exists() && !files.exists() && SessionStore::open(dir.path(), "delete-this").is_err());
        assert_eq!((left("delete-this"), left("delete-not")), (0, 2), "nothing of it is left, and the other is whole");
        other.delete(true).unwrap();
    }

    #[test]
    fn a_session_another_program_has_open_is_not_deleted() {
        let dir = tempdir().unwrap();
        for (id, mark) in [("delete-at-work", "delete-at-work.working"), ("delete-open", "delete-open.files/undo.lock")] {
            let mut store = SessionStore::create(dir.path(), "m", Some(id.into()), None, None).unwrap();
            store.append_message(&Message::user_text("one")).unwrap();
            fs::create_dir_all(store.files_dir()).unwrap();
            let (log, mark) = (store.path.clone(), store.path.with_file_name(mark));
            // As the other program holds it: by a handle of its own.
            let theirs = fs::File::create(&mark).unwrap();
            meccha_sys::fs::try_lock(&theirs).unwrap();
            let why = store.delete(true).unwrap_err().to_string();
            assert!(why.starts_with("nothing was deleted"), "{why}");
            assert!(log.is_file() && log.with_extension("files").is_dir());
            drop(theirs);
            SessionStore::open(dir.path(), id).unwrap().0.delete(true).unwrap();
        }
    }

    /// A session with something in it.
    fn talked(dir: &Path, id: &str) -> SessionStore {
        let mut store = SessionStore::create(dir, "m", Some(id.into()), None, None).unwrap();
        store.append_message(&Message::user_text("one")).unwrap();
        store
    }

    #[test]
    fn a_session_that_only_stands_open_is_not_deleted() {
        let dir = tempdir().unwrap();
        let store = talked(dir.path(), "delete-idle");
        let (log, mark) = (store.path.clone(), store.path.with_extension("open"));
        // Two windows have it open, and nothing is asked in either.
        let (one, two) = (held::open(&log).unwrap(), held::open(&log).unwrap());
        assert_eq!(store.stands().0, "open");
        drop(one);
        // Their word that it is closed does not count against what is known.
        let why = store.clone().delete(true).unwrap_err().to_string();
        assert!(why.contains("nothing was deleted") && why.contains("open in another window"), "{why}");
        assert!(log.is_file());
        drop(two);
        // What a process that is gone left there, and the number in it is that
        // of a program which runs, says nothing.
        assert!(mark.is_file());
        fs::write(&mark, std::process::id().to_string()).unwrap();
        assert_eq!(store.stands(), ("closed", None));
        store.delete(false).unwrap();
        assert!(!log.exists() && !mark.exists());
    }

    #[test]
    fn where_nobody_can_say_whether_it_is_open_the_person_is_told() {
        let dir = tempdir().unwrap();
        let store = talked(dir.path(), "delete-untold");
        let (open, why) = store.stands();
        assert!(open == "unknown" && why.unwrap().contains("earlier version"), "{why:?}");
        let why = store.clone().delete(false).unwrap_err().to_string();
        assert!(why.contains("nothing was deleted") && why.contains("cannot be told") && why.contains("--closed"), "{why}");
        assert!(store.path.is_file());
        store.delete(true).unwrap();
    }

    #[test]
    fn a_session_in_which_something_runs_on_is_not_deleted() {
        use crate::daemon::{jobs, mission, process_start_time, state_dir};
        let dir = tempdir().unwrap();
        let store = talked(dir.path(), "delete-runs-on");
        drop(held::open(&store.path));
        let me = std::process::id() as i32;
        let mut job = jobs::JobRecord {
            id: "b1".into(),
            command: "npm run dev".into(),
            description: String::new(),
            pid: me,
            pgid: me,
            start_time: process_start_time(me),
            started_at: now_iso(),
            log: dir.path().join("log"),
            exit_file: dir.path().join("exit"),
            cwd: dir.path().into(),
        };
        let helper = store.files_dir().join("subagents/a1");
        fs::create_dir_all(jobs::jobs_dir(&helper)).unwrap();
        jobs::save(&helper, &job).unwrap();
        let why = store.clone().delete(true).unwrap_err().to_string();
        assert!(why.contains("still runs") && why.contains("npm run dev"), "{why}");
        // The number is that of another program now.
        job.start_time = job.start_time.map(|t| t.wrapping_sub(1));
        jobs::save(&helper, &job).unwrap();
        assert_eq!(store.stands(), ("closed", None));
        // Of one that was noted without its start nobody can say.
        job.start_time = None;
        jobs::save(&helper, &job).unwrap();
        assert_eq!(store.stands().0, "unknown");
        assert!(store.clone().delete(false).is_err());

        let mut record = mission::MissionRecord::new(&mission::MissionSpec { goal: "Go on".into(), cwd: dir.path().into(), ..Default::default() });
        record.session_id = Some("delete-runs-on".into());
        record.status = mission::Status::Parked;
        fs::create_dir_all(mission::missions_dir(&state_dir())).unwrap();
        mission::save(&state_dir(), &record).unwrap();
        let why = store.clone().delete(true).unwrap_err().to_string();
        assert!(why.contains("a mission goes on") && why.contains(record.short_id()), "{why}");
        fs::remove_file(mission::missions_dir(&state_dir()).join(format!("{}.json", record.id))).unwrap();
        store.delete(true).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_folder_is_not_followed() {
        let (dir, away) = (tempdir().unwrap(), tempdir().unwrap());
        let mut store = SessionStore::create(dir.path(), "m", Some("delete-link".into()), None, None).unwrap();
        store.append_message(&Message::user_text("one")).unwrap();
        fs::write(away.path().join("theirs.txt"), "theirs").unwrap();
        let (log, files) = (store.path.clone(), store.files_dir());
        let _ = fs::remove_dir_all(&files);
        std::os::unix::fs::symlink(away.path(), &files).unwrap();
        assert!(store.delete(true).is_err());
        assert!(log.is_file() && away.path().join("theirs.txt").is_file());
        fs::remove_file(files).unwrap();
        fs::remove_file(log).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn v7_transcripts_are_private_and_keep_stand_ins_not_secrets() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempdir().unwrap();
        let value = crate::security::secrets::unique("v7log");
        crate::security::secrets::register("V7_LOG_TOKEN", &value, "environment");
        let path = dir.path().join("transcript.jsonl");
        let record = SessionRecord::Message { message: Message::user_text(format!("the token is {value}")), timestamp: "t".into() };
        append_log_record(&path, &record).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&value) && text.contains("‹secret:V7_LOG_TOKEN"), "{text}");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn round_trip_session_and_fork() {
        let dir = tempdir().unwrap();
        let cwd = dir.path();
        let mut store = SessionStore::create(cwd, "test-model", Some("abc-123".into()), None, None).unwrap();
        store.append_message(&Message::user_text("hello")).unwrap();
        store.append_message(&Message::assistant_text("world")).unwrap();
        store.set_title("Greeting").unwrap();

        let (opened, messages) = SessionStore::open(cwd, "abc-123").unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(opened.meta.title.as_deref(), Some("Greeting"));
        let infos = list_sessions(Some(cwd)).unwrap();
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].title, "Greeting");

        let forked = opened.fork_from(cwd, &messages, Some("def-456".into())).unwrap();
        assert_eq!(forked.meta.parent_id.as_deref(), Some("abc-123"));
        let (_, forked_messages) = SessionStore::open(cwd, "def-456").unwrap();
        assert_eq!(forked_messages.len(), 2);
    }

    #[test]
    fn long_logs_are_streamed_and_snapshots_reset_the_history() {
        let dir = tempdir().unwrap();
        let cwd = dir.path();
        let mut store = SessionStore::create(cwd, "m", Some("long-1".into()), None, None).unwrap();
        store.append_message(&Message::user_text("Original task")).unwrap();
        for i in 0..3_000 {
            store.append_message(&Message::assistant_text(format!("step {i} {}", "x".repeat(200)))).unwrap();
        }
        store
            .save_snapshot(&[Message::user_text("<conversation_summary>\ns\n</conversation_summary>"), Message::assistant_text("tail")])
            .unwrap();
        store.append_message(&Message::user_text("next")).unwrap();
        let infos = list_sessions(Some(cwd)).unwrap();
        assert_eq!(infos[0].message_count, 3);
        assert_eq!(infos[0].title, "Original task");
        let (_, messages) = SessionStore::latest(cwd).unwrap().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[2].text(), "next");
        assert_eq!(prompt_timeline(&store.path).len(), 2);
        let _ = fs::remove_dir_all(project_sessions_dir(cwd));
    }

    #[test]
    fn loading_starts_at_the_last_snapshot_and_survives_a_cut_off_one() {
        let dir = tempdir().unwrap();
        let cwd = dir.path();
        let mut store = SessionStore::create(cwd, "m", Some("snap-1".into()), None, None).unwrap();
        store.append_message(&Message::user_text("Original task")).unwrap();
        store.append_message(&Message::assistant_text("old reply")).unwrap();
        store.save_snapshot(&[Message::user_text("summary"), Message::assistant_text("tail")]).unwrap();
        store.append_message(&Message::user_text("after the snapshot")).unwrap();
        let (_, messages) = SessionStore::open(cwd, "snap-1").unwrap();
        assert_eq!(messages.iter().map(|m| m.text()).collect::<Vec<_>>(), ["summary", "tail", "after the snapshot"]);
        assert_eq!(list_sessions(Some(cwd)).unwrap()[0].message_count, 3);

        // A process killed mid-write leaves a snapshot cut off: it changes
        // nothing, and the snapshot before it still counts.
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new().append(true).open(&store.path).unwrap();
        writeln!(file, "{{\"type\":\"snapshot\",\"messages\":[{{\"role\":\"user\",\"cont").unwrap();
        drop(file);
        store.append_message(&Message::assistant_text("last")).unwrap();
        let (_, messages) = SessionStore::open(cwd, "snap-1").unwrap();
        assert_eq!(messages.iter().map(|m| m.text()).collect::<Vec<_>>(), ["summary", "tail", "after the snapshot", "last"]);
        assert_eq!(list_sessions(Some(cwd)).unwrap()[0].message_count, 4);
        assert_eq!(list_sessions(Some(cwd)).unwrap()[0].title, "Original task");
        let _ = fs::remove_dir_all(project_sessions_dir(cwd));
    }

    #[test]
    fn a_listing_says_which_sessions_stopped_in_the_middle() {
        let dir = tempdir().unwrap();
        let cwd = dir.path();
        let mut store = SessionStore::create(cwd, "m", Some("mid-1".into()), None, None).unwrap();
        let unfinished = || list_sessions(Some(cwd)).unwrap()[0].unfinished;
        store.append_message(&Message::user_text("go")).unwrap();
        assert!(unfinished());
        store.append_message(&tool_use("t1")).unwrap();
        assert!(unfinished());
        store.append_message(&Message::assistant_text("done")).unwrap();
        assert!(!unfinished());
        append_log_record(&store.path, &SessionRecord::Piece { text: "and".into(), over: false }).unwrap();
        assert!(unfinished());
        store.append_message(&Message::user_text("more")).unwrap();
        store.append_message(&Message::assistant_text("all of it")).unwrap();
        assert!(!unfinished());
        store.append_message(&Message::user_text("and?")).unwrap();
        store.append_message(&Message::assistant_text(format!("half\n\n{REPLY_STOPPED}"))).unwrap();
        assert!(unfinished());
        assert!(serde_json::to_value(&list_sessions(Some(cwd)).unwrap()[0]).unwrap()["unfinished"].as_bool().unwrap());
        let _ = fs::remove_dir_all(project_sessions_dir(cwd));
    }

    #[test]
    fn borrowed_records_are_written_as_session_records() {
        let message = Message::assistant_text("hi");
        let borrowed = serde_json::to_string(&RecordRef::Message { message: &message, timestamp: "t".into() }).unwrap();
        let owned = serde_json::to_string(&SessionRecord::Message { message: message.clone(), timestamp: "t".into() }).unwrap();
        assert_eq!(borrowed, owned);
        assert!(borrowed.starts_with(MESSAGE_PREFIX));
        let history = vec![Message::user_text("a"), message];
        let borrowed = serde_json::to_string(&RecordRef::Snapshot { messages: &history }).unwrap();
        let owned = serde_json::to_string(&SessionRecord::Snapshot { messages: history.clone() }).unwrap();
        assert_eq!(borrowed, owned);
        assert!(borrowed.starts_with(SNAPSHOT_PREFIX));

        let dir = tempdir().unwrap();
        let log = dir.path().join(SUBAGENT_LOG);
        append_log_message(&log, &Message::user_text("old")).unwrap();
        append_log_snapshot(&log, &history).unwrap();
        append_log_message(&log, &Message::user_text("new")).unwrap();
        let read = read_message_log(&log).unwrap();
        assert_eq!(read.iter().map(|m| m.text()).collect::<Vec<_>>(), ["a", "hi", "new"]);
    }

    fn tool_use(id: &str) -> Message {
        Message {
            role: "assistant".into(),
            content: vec![Block::ToolUse {
                id: id.into(),
                name: "Bash".into(),
                input: serde_json::json!({"command": "ls"}),
            }],
            said: None,
        }
    }

    #[test]
    fn dangling_tool_calls_are_closed() {
        let mut messages = vec![Message::user_text("go"), tool_use("t1")];
        assert_eq!(close_dangling_tool_calls(&mut messages), 1);
        assert_eq!(messages.len(), 3);
        assert!(matches!(&messages[2].content[0], Block::ToolResult { tool_use_id, is_error: true, .. } if tool_use_id == "t1"));
        // A prompt typed after the killed call keeps its text, after the result.
        let mut messages = vec![tool_use("t2"), Message::user_text("next")];
        assert_eq!(close_dangling_tool_calls(&mut messages), 1);
        assert_eq!(messages.len(), 2);
        assert!(matches!(&messages[1].content[0], Block::ToolResult { .. }));
        assert_eq!(messages[1].text().trim(), "next");
        // Answered calls are left alone.
        assert_eq!(close_dangling_tool_calls(&mut messages), 0);
    }

    #[test]
    fn export_reads_like_the_transcript() {
        let meta = SessionMeta {
            id: "0e923b4b-aaaa".into(),
            cwd: "/work/proj".into(),
            created_at: "2026-01-02T03:04:05Z".into(),
            updated_at: "2026-01-02T03:04:05Z".into(),
            model: "m".into(),
            title: Some("Fix the parser".into()),
            parent_id: None,
            summary: None,
            version: String::new(),
        };
        let messages = vec![
            Message::user_text("fix it"),
            Message {
                role: "assistant".into(),
                content: vec![
                    Block::Text { text: "Reading.".into() },
                    Block::ToolUse {
                        id: "a".into(),
                        name: "Read".into(),
                        input: serde_json::json!({"file_path": "/work/proj/src/x.rs"}),
                    },
                ],
                said: None,
            },
            Message::user_blocks(vec![Block::ToolResult {
                tool_use_id: "a".into(),
                content: "fn main() {}\n/work/proj/src/y.rs".into(),
                is_error: false,
            }]),
        ];
        let md = export_markdown(&messages, Some(&meta));
        assert!(md.starts_with("# Fix the parser\n"));
        assert!(md.contains("> fix it\n"));
        assert!(md.contains("● Read(src/x.rs)\n  ⎿ Read 2 lines\n"));
        assert!(!md.contains("/work/proj/src"));
        assert!(!md.contains("## User") && !md.contains("\"file_path\""));
        assert!(default_export_path(&meta).ends_with("exports/0e923b4b-fix-the-parser.md"));
    }

    #[test]
    fn a_shortened_result_says_that_only_the_copy_is_short() {
        let long = format!("first line\n{}\nlast line", "x".repeat(5_000));
        let result = |content: &str| Message::user_blocks(vec![Block::ToolResult { tool_use_id: "t1".into(), content: content.into(), is_error: false }]);
        let text = transcript_for_summary(&[result(&long), result("short")]);
        assert!(text.contains("first line") && text.contains("last line") && text.contains("left out of this copy only"), "{text}");
        assert!(text.chars().count() < 1_500 && text.contains("error=false): short\n"), "{text}");
    }
}
