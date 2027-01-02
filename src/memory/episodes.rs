//! The episode log: `episodes/YYYY-MM/<session>.jsonl`, append-only and
//! written only by the harness. Each event has an id (`<session8>-<n>`,
//! cited as `ep:<id>`) and a UTC timestamp. Nothing here is ever edited or
//! deleted; compaction appends what it is about to summarize.

use super::{append_line, project_root, SessionMemory, Trust};
use crate::tools::{AppState, ToolContext};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Event {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub ts: String,
    #[serde(default)]
    pub session: String,
    /// `user`, `steer`, `command`, `fail_to_pass`, `edit`, `agent_report`,
    /// `ledger`, `question`, `dead_end`, `decision`, `claim`, `conflict`,
    /// `compaction`, `consolidation`, `learning`, `lesson`, `memory_check`,
    /// `offer` (a skill offered for what is asked again and again).
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_from: Vec<String>,
    #[serde(default, skip_serializing_if = "is_trusted")]
    pub trust: Trust,
    /// The harness can vouch that no third-party content had entered the
    /// session when it logged this. Absent (older logs) means unknown.
    /// `trust` is about the entry itself; this is about what its text may
    /// have been written from.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clean: bool,
}

fn is_trusted(trust: &Trust) -> bool {
    *trust == Trust::Trusted
}

impl Event {
    pub fn new(kind: &str, text: impl Into<String>) -> Self {
        Self {
            id: String::new(),
            ts: String::new(),
            session: String::new(),
            kind: kind.to_string(),
            text: text.into(),
            data: Value::Null,
            derived_from: Vec::new(),
            trust: Trust::Trusted,
            clean: false,
        }
    }

    /// Something was run or changed, or the person spoke. Every other entry
    /// is what an agent said about the work.
    pub fn is_observation(&self) -> bool {
        matches!(self.kind.as_str(), "command" | "fail_to_pass" | "edit" | "user" | "steer")
    }

    /// A user message or steer that reacted to the agent's earlier work, or
    /// a command that went from failing to passing: the only signals
    /// consolidation learns from.
    pub fn is_verified_outcome(&self) -> bool {
        match self.kind.as_str() {
            "fail_to_pass" | "steer" => true,
            "user" => self.data.get("followup").and_then(Value::as_bool).unwrap_or(false),
            _ => false,
        }
    }
}

/// Where events of the store at `root` are written.
pub fn episodes_dir(root: &Path) -> PathBuf {
    super::own::books(root).join("episodes")
}

/// Every place they are read from: a store that came with its folder may
/// have brought a log of its own.
pub fn episodes_dirs(root: &Path) -> Vec<PathBuf> {
    let (own, there) = (episodes_dir(root), root.join("episodes"));
    if own == there { vec![own] } else { vec![there, own] }
}

pub(crate) fn short_session(session: &str) -> String {
    let cleaned: String = session.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    if cleaned.is_empty() {
        "session".to_string()
    } else {
        cleaned
    }
}

fn safe_file_name(session: &str) -> String {
    let name: String = session
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if name.is_empty() {
        "session".to_string()
    } else {
        name
    }
}

/// Events already logged for this session, across months (for resumed
/// sessions, so ids keep counting up).
fn existing_count(root: &Path, session: &str) -> u64 {
    let file = format!("{}.jsonl", safe_file_name(session));
    let Ok(months) = std::fs::read_dir(episodes_dir(root)) else {
        return 0;
    };
    months
        .flatten()
        .map(|month| month.path().join(&file))
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .map(|text| text.lines().filter(|l| !l.trim().is_empty()).count() as u64)
        .sum()
}

/// Append an event to the store at `root` and return its id.
pub fn append_at(root: &Path, session: &str, mem: &SessionMemory, mut event: Event) -> Option<String> {
    let seq = {
        let mut inner = mem.inner.lock().unwrap();
        let next = match inner.next_seq {
            Some(n) => n,
            None => existing_count(root, session) + 1,
        };
        inner.next_seq = Some(next + 1);
        next
    };
    // A timestamp already set (an imported or replayed event) is kept.
    let now = chrono::DateTime::parse_from_rfc3339(&event.ts).map(|t| t.with_timezone(&chrono::Utc)).unwrap_or_else(|_| chrono::Utc::now());
    event.id = format!("{}-{seq}", short_session(session));
    event.ts = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    event.session = session.to_string();
    let path = episodes_dir(root)
        .join(now.format("%Y-%m").to_string())
        .join(format!("{}.jsonl", safe_file_name(session)));
    let line = serde_json::to_string(&event).ok()?;
    append_line(&path, &line).ok()?;
    Some(event.id)
}

/// Append an event for the agent behind `ctx` (project store).
pub fn append(ctx: &ToolContext, event: Event) -> Option<String> {
    append_at(&project_root(&ctx.cwd), &ctx.session_id, &ctx.state.memory, event)
}

/// Record a user prompt (or a steer typed mid-turn). A prompt that follows
/// the agent's own work is a follow-up: a correction or redirection, and a
/// verified signal for consolidation. Root agent only.
pub fn record_user(state: &AppState, cwd: &Path, session: &str, depth: usize, text: &str, steer: bool) {
    if depth > 0 || text.trim().is_empty() {
        return;
    }
    let followup = state.memory.acted();
    let mut event = Event::new(if steer { "steer" } else { "user" }, crate::tools::truncate_text(text.trim(), 4_000));
    if !steer {
        event.data = serde_json::json!({"followup": followup});
    }
    append_at(&project_root(cwd), session, &state.memory, event);
}

/// Before compaction summarizes `transcript`, keep it in the episode log
/// so nothing summarized away is lost. Root agent only.
pub fn record_compaction(state: &AppState, cwd: &Path, session: &str, depth: usize, number: usize, transcript: &str) -> Option<String> {
    record_compaction_with(state, cwd, session, depth, number, transcript, Value::Null)
}

/// [`record_compaction`] with what it covers: when the session log keeps
/// every message, `text` is a compact digest and `covers` (`{"session":
/// <session8>, "from": a, "to": b}`) points at the exact messages, so
/// nothing is clipped and nothing is stored twice.
pub fn record_compaction_with(state: &AppState, cwd: &Path, session: &str, depth: usize, number: usize, text: &str, covers: Value) -> Option<String> {
    if depth > 0 {
        return None;
    }
    let mut event = Event::new("compaction", crate::tools::truncate_text(text, 60_000));
    event.data = if covers.is_null() { serde_json::json!({"compaction": number}) } else { serde_json::json!({"compaction": number, "covers": covers}) };
    if state.memory.tainted() {
        event.trust = Trust::Untrusted;
    }
    append_at(&project_root(cwd), session, &state.memory, event)
}

/// Whether the last command this session logged was logged while the harness
/// could vouch for its context: a restored history is only as clean.
pub fn session_clean(root: &Path, session: &str) -> bool {
    of_session(root, session).iter().rev().find(|e| e.session == session && e.kind == "command").is_some_and(|e| e.clean)
}

/// What `session` itself logged in the store at `root`, oldest first.
pub fn of_session(root: &Path, session: &str) -> Vec<Event> {
    let file = format!("{}.jsonl", safe_file_name(session));
    let mut months: Vec<PathBuf> = episodes_dirs(root).iter().filter_map(|dir| std::fs::read_dir(dir).ok()).flat_map(|dir| dir.flatten().map(|month| month.path())).collect();
    months.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    months.iter().filter_map(|month| std::fs::read_to_string(month.join(&file)).ok()).flat_map(|text| text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect::<Vec<Event>>()).collect()
}

/// The logs of a store, the oldest month first.
pub fn logs(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = episodes_dirs(root)
        .into_iter()
        .flat_map(walkdir::WalkDir::new)
        .flatten()
        .filter(|e| e.file_type().is_file() && e.path().extension().map(|x| x == "jsonl").unwrap_or(false))
        .map(|e| e.path().to_path_buf())
        .collect();
    files.sort_by(|a, b| a.iter().rev().nth(1).cmp(&b.iter().rev().nth(1)).then_with(|| a.cmp(b)));
    files
}

/// Every event in a store, oldest month first, in file order.
pub fn read_all(root: &Path) -> Vec<Event> {
    let mut out = Vec::new();
    for file in logs(root) {
        if let Ok(text) = std::fs::read_to_string(&file) {
            out.extend(text.lines().filter_map(|line| serde_json::from_str::<Event>(line).ok()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_append_only_with_unique_ids_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".meccha/memory");
        let mem = SessionMemory::default();
        let a = append_at(&root, "abc-123", &mem, Event::new("command", "one")).unwrap();
        let b = append_at(&root, "abc-123", &mem, Event::new("command", "two")).unwrap();
        assert_ne!(a, b);
        // A resumed session (fresh in-memory state) keeps counting.
        let fresh = SessionMemory::default();
        let c = append_at(&root, "abc-123", &fresh, Event::new("user", "three")).unwrap();
        assert_eq!(c, "abc123-3");
        let all = read_all(&root);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].text, "one");
        assert!(!all[0].ts.is_empty());
    }

    #[test]
    fn only_followups_steers_and_fixes_count_as_verified() {
        let state = AppState::default();
        let dir = tempfile::tempdir().unwrap();
        record_user(&state, dir.path(), "s1", 0, "build me a thing", false);
        state.memory.mark_acted();
        record_user(&state, dir.path(), "s1", 0, "no, use the other API", false);
        record_user(&state, dir.path(), "s1", 1, "subagent prompt", false);
        let events = read_all(&project_root(dir.path()));
        assert_eq!(events.len(), 2, "subagents do not write episodes");
        assert!(!events[0].is_verified_outcome());
        assert!(events[1].is_verified_outcome());
        assert!(Event::new("fail_to_pass", "x").is_verified_outcome());
        assert!(!Event::new("command", "x").is_verified_outcome());
    }
}
