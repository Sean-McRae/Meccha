//! Persistent session transcripts (JSONL) with continue, resume, fork, listing,
//! and Markdown export.

use crate::config::config_dir;
use crate::context::encode_project_dir;
use crate::provider::{Block, Message};
use anyhow::{anyhow, Context as _, Result};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
}

#[derive(Clone, Debug)]
pub struct SessionStore {
    pub meta: SessionMeta,
    pub path: PathBuf,
}

pub fn sessions_root() -> PathBuf {
    config_dir().join("projects")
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

pub fn session_file(cwd: &Path, id: &str) -> PathBuf {
    project_sessions_dir(cwd).join(format!("{id}.jsonl"))
}

fn parse_records(path: &Path) -> Result<(SessionMeta, Vec<Message>, Option<String>, Option<String>)> {
    let text = fs::read_to_string(path).with_context(|| format!("reading session {}", path.display()))?;
    let mut meta: Option<SessionMeta> = None;
    let mut messages = Vec::new();
    let mut title: Option<String> = None;
    let mut summary: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let record: SessionRecord = match serde_json::from_str(line) {
            Ok(record) => record,
            Err(_) => continue,
        };
        match record {
            SessionRecord::Meta { meta: m } => {
                if meta.is_none() {
                    meta = Some(m);
                }
            }
            SessionRecord::Message { message, .. } => messages.push(message),
            SessionRecord::Title { title: t } => title = Some(t),
            SessionRecord::Summary { summary: s } => summary = Some(s),
            SessionRecord::Snapshot { messages: snapshot } => messages = snapshot,
        }
    }
    let mut meta = meta.ok_or_else(|| anyhow!("session {} has no metadata record", path.display()))?;
    if let Some(t) = &title {
        meta.title = Some(t.clone());
    }
    Ok((meta, messages, title, summary))
}

fn derive_title(messages: &[Message]) -> String {
    for message in messages {
        if message.role == "user" {
            let text = message.text();
            let trimmed = text.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('<') {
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
        };
        let path = session_file(cwd, &id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("creating session {}", path.display()))?;
        writeln!(
            file,
            "{}",
            serde_json::to_string(&SessionRecord::Meta { meta: meta.clone() })?
        )?;
        Ok(Self { meta, path })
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
        let (meta, messages, _, _) = parse_records(&candidate)?;
        Ok((
            Self {
                meta,
                path: candidate,
            },
            messages,
        ))
    }

    pub fn latest(cwd: &Path) -> Result<Option<(Self, Vec<Message>)>> {
        let dir = project_sessions_dir(cwd);
        if !dir.is_dir() {
            return Ok(None);
        }
        let mut best: Option<(SystemTime, PathBuf, SessionMeta, Vec<Message>)> = None;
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
            let Ok((meta, messages, _, _)) = parse_records(&path) else {
                continue;
            };
            if messages.is_empty() {
                continue;
            }
            if best.as_ref().map(|(t, _, _, _)| modified > *t).unwrap_or(true) {
                best = Some((modified, path, meta, messages));
            }
        }
        let Some((_, path, meta, messages)) = best else {
            return Ok(None);
        };
        Ok(Some((
            Self {
                meta,
                path,
            },
            messages,
        )))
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
        Ok(store)
    }

    pub fn append_message(&mut self, message: &Message) -> Result<()> {
        let record = SessionRecord::Message {
            message: message.clone(),
            timestamp: now_iso(),
        };
        self.append_record(&record)?;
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
        self.append_record(&SessionRecord::Snapshot {
            messages: messages.to_vec(),
        })
    }

    fn append_record(&self, record: &SessionRecord) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("opening session {}", self.path.display()))?;
        writeln!(file, "{}", serde_json::to_string(record)?)?;
        Ok(())
    }

    pub fn files_dir(&self) -> PathBuf {
        self.path.with_extension("files")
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
            let Ok((meta, messages, title, _)) = parse_records(&path) else {
                continue;
            };
            if messages.is_empty() {
                continue;
            }
            let title = title
                .or_else(|| meta.title.clone())
                .unwrap_or_else(|| derive_title(&messages));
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
                    message_count: messages.len(),
                    model: meta.model,
                    parent_id: meta.parent_id,
                    path: path.to_string_lossy().to_string(),
                },
            ));
        }
    }
    infos.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(infos.into_iter().map(|(_, info)| info).collect())
}

pub fn transcript_for_summary(messages: &[Message]) -> String {
    let mut out = String::new();
    for message in messages {
        let role = if message.role == "assistant" { "Assistant" } else { "User" };
        for block in &message.content {
            match block {
                Block::Text { text } => {
                    out.push_str(&format!("{role}: {}\n\n", text.trim()));
                }
                Block::ToolUse { name, input, .. } => {
                    let compact = serde_json::to_string(input).unwrap_or_default();
                    out.push_str(&format!(
                        "{role} tool call {name}: {}\n\n",
                        compact.chars().take(600).collect::<String>()
                    ));
                }
                Block::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    out.push_str(&format!(
                        "Tool result ({tool_use_id}, error={is_error}): {}\n\n",
                        content.chars().take(1200).collect::<String>()
                    ));
                }
                Block::Thinking { .. } => {}
            }
        }
    }
    out
}

pub fn export_markdown(messages: &[Message], meta: Option<&SessionMeta>) -> String {
    let mut out = String::from("# Meccha session export\n\n");
    if let Some(meta) = meta {
        out.push_str(&format!("- Session: `{}`\n- Model: `{}`\n- Working directory: `{}`\n- Created: {}\n\n", meta.id, meta.model, meta.cwd, meta.created_at));
    }
    for message in messages {
        let title = if message.role == "assistant" { "Assistant" } else { "User" };
        out.push_str(&format!("## {title}\n\n"));
        for block in &message.content {
            match block {
                Block::Text { text } => {
                    out.push_str(text.trim());
                    out.push_str("\n\n");
                }
                Block::Thinking { .. } => {}
                Block::ToolUse { name, input, .. } => {
                    out.push_str(&format!(
                        "**Tool call:** `{}`\n\n```json\n{}\n```\n\n",
                        name,
                        serde_json::to_string_pretty(input).unwrap_or_default()
                    ));
                }
                Block::ToolResult {
                    content, is_error, ..
                } => {
                    out.push_str(&format!(
                        "**Tool result{}:**\n\n```\n{}\n```\n\n",
                        if *is_error { " (error)" } else { "" },
                        content.chars().take(8000).collect::<String>()
                    ));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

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
}
