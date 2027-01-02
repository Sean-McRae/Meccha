//! Built-in tool definitions, shared tool state, checkpoints, and dispatch.

mod ask;
pub mod behind;
pub mod browser;
pub mod compare;
pub mod paint;
pub mod pictures;
pub mod computer;
pub mod screens;
pub mod context_tools;
pub mod find;
pub mod fs_tools;
pub mod generate;
pub mod listen;
pub mod mark;
pub mod monitor;
pub mod names;
mod office;
pub mod order_news;
pub mod pages;
pub mod picture;
pub mod readers;
pub mod ready;
pub mod record;
pub mod registry;
pub mod rehearse;
pub mod repl;
pub mod running;
pub mod sandbox;
pub mod script;
pub mod shell;
pub mod so_far;
pub mod solid;
pub mod stops;
pub mod tell;
pub mod terminal;
pub mod watch;
pub mod web;
pub mod worktree;

pub(crate) use ask::{ask_person, UNANSWERED};

use crate::agent::{self, AgentEvent};
use crate::config::{resolve_user_path, PermissionMode};
use crate::harness::{self, Mission, SessionState};
use crate::permissions::PermissionEngine;
use crate::provider::{ToolDef, Usage};
use crate::runtime::Runtime;
use crate::skill_names::Hit;
use crate::ui::Prompter;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::process::Child;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone, Debug)]
pub struct ToolOutcome {
    pub output: String,
    pub is_error: bool,
    /// A picture for the model to look at, sent after the result.
    pub image: Option<crate::provider::Block>,
}

impl ToolOutcome {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            is_error: false,
            image: None,
        }
    }

    pub fn err(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            is_error: true,
            image: None,
        }
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Checkpoint {
    pub path: PathBuf,
    pub backup: Option<PathBuf>,
    pub existed: bool,
    pub created_at: String,
    /// What the file was right after Meccha's change ([`fingerprint`]), so
    /// undoing never takes a later change by someone else with it. `None`
    /// when the change was never seen to finish.
    #[serde(default)]
    pub after: Option<String>,
    /// The file changed while a command ran. The command may not be what
    /// changed it, so undoing keeps a copy.
    #[serde(default)]
    pub during_command: bool,
    /// The file's permissions before, where its backup has others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    /// The topmost folder that was made for the file: it goes with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_dir: Option<PathBuf>,
    /// Undoing does not bring this back, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost: Option<String>,
    /// Not a change to undo, only something to know when undoing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aside: bool,
    /// An empty folder that was deleted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folder: bool,
    /// Git's branches, index and settings as a whole: the backup is what
    /// `security::rewind::git` made of them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub git: bool,
}

/// How many of the newest entries hold the last `count` changes, with what
/// there is to know beside them.
pub fn newest_changes(list: &[Checkpoint], count: usize) -> usize {
    let mut changes = list.iter().rev().enumerate().filter(|(_, c)| !c.aside).map(|(n, _)| n + 1);
    changes.nth(count.saturating_sub(1)).unwrap_or(list.len())
}

/// What undoing one change came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reverted {
    Restored(PathBuf),
    /// Deleted: it was created by the change.
    Removed(PathBuf),
    /// Nothing to do: the file is already gone.
    Gone(PathBuf),
    /// Left alone: it changed after Meccha's edit.
    Kept(PathBuf),
    /// Not brought back, and why.
    Lost(PathBuf, String),
}

/// The result of `/undo`, `/rewind` and the Checkpoint tool.
#[derive(Clone, Debug, Default)]
pub struct Undone {
    pub steps: Vec<Reverted>,
    /// Contents that may be someone else's work, and where a copy is.
    pub copies: Vec<(PathBuf, PathBuf)>,
}

impl Undone {
    /// Changes undone (not those left alone or lost).
    pub fn count(&self) -> usize {
        self.steps.iter().filter(|s| !matches!(s, Reverted::Kept(_) | Reverted::Lost(..))).count()
    }

    /// What was not brought back, each once, and why.
    pub fn lost(&self) -> Vec<(PathBuf, String)> {
        let mut out: Vec<(PathBuf, String)> = Vec::new();
        for step in &self.steps {
            if let Reverted::Lost(path, why) = step {
                if !out.iter().any(|(p, w)| p == path && w == why) {
                    out.push((path.clone(), why.clone()));
                }
            }
        }
        out
    }

    /// Each file put back, once, and whether it was deleted.
    pub fn files(&self) -> Vec<(PathBuf, bool)> {
        let mut out: Vec<(PathBuf, bool)> = Vec::new();
        for step in &self.steps {
            let (path, removed) = match step {
                Reverted::Restored(p) => (p, false),
                Reverted::Removed(p) => (p, true),
                _ => continue,
            };
            out.retain(|(p, _)| p != path);
            out.push((path.clone(), removed));
        }
        // Back to a later state than the one asked for is not back.
        out.retain(|(p, _)| !self.steps.iter().any(|s| matches!(s, Reverted::Lost(l, _) if l == p)));
        out
    }

    /// The folder the copies are in.
    pub fn copies_dir(&self) -> PathBuf {
        self.copies.first().and_then(|(_, copy)| copy.parent()).map(PathBuf::from).unwrap_or_default()
    }

    /// Files left alone because they changed after Meccha's edit.
    pub fn kept(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for step in &self.steps {
            if let Reverted::Kept(path) = step {
                if !out.contains(path) {
                    out.push(path.clone());
                }
            }
        }
        out
    }
}

impl std::fmt::Display for Undone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut lines: Vec<String> = Vec::new();
        for step in &self.steps {
            lines.push(match step {
                Reverted::Restored(p) => format!("Restored {}", meccha_sys::path::shown(p)),
                Reverted::Removed(p) => format!("Removed newly created file {}", meccha_sys::path::shown(p)),
                Reverted::Gone(p) => format!("Nothing to restore for {}", meccha_sys::path::shown(p)),
                Reverted::Kept(_) | Reverted::Lost(..) => continue,
            });
        }
        for path in self.kept() {
            lines.push(format!("Left alone {}: it changed after Meccha's edit (by the user or another program), so undoing would lose that change", meccha_sys::path::shown(&path)));
        }
        for (path, why) in self.lost() {
            lines.push(format!("Not brought back: {}: {why}", path.display()));
        }
        match self.copies.as_slice() {
            [] => {}
            [(path, copy)] => lines.push(format!("The replaced contents of {} are kept in {}", meccha_sys::path::shown(&path), meccha_sys::path::shown(&copy))),
            many => lines.push(format!("The replaced contents of {} files are kept in {}", many.len(), meccha_sys::path::shown(&self.copies_dir()))),
        }
        match lines.len() {
            0 => write!(f, "No file checkpoints to undo."),
            _ if self.count() == 0 => write!(f, "Nothing was undone:\n- {}", lines.join("\n- ")),
            _ => write!(f, "Rewound {} checkpoint(s):\n- {}", self.count(), lines.join("\n- ")),
        }
    }
}

pub struct BackgroundTask {
    pub id: String,
    pub command: String,
    /// The call's `description` (what the command is for), if it had one.
    pub description: String,
    pub output_path: PathBuf,
    pub child: Arc<Mutex<Option<Child>>>,
    pub status: Arc<Mutex<String>>,
    pub started_at: String,
    /// Bytes of the log already returned by BashOutput (each poll returns
    /// only what is new).
    pub read_offset: Arc<AtomicU64>,
    pub going: Arc<behind::Going>,
}

impl Clone for BackgroundTask {
    fn clone(&self) -> Self {
        Self {
            id: self.id.clone(),
            command: self.command.clone(),
            description: self.description.clone(),
            output_path: self.output_path.clone(),
            child: self.child.clone(),
            status: self.status.clone(),
            started_at: self.started_at.clone(),
            read_offset: self.read_offset.clone(),
            going: self.going.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubagentEntry {
    /// `text`, `thinking`, `tool`, `tool_result`, or `notice`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub text: String,
    #[serde(default)]
    pub is_error: bool,
    /// Full tool input for `tool` entries, so viewers can show every argument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    /// Milliseconds since the subagent started when this entry was recorded.
    #[serde(default)]
    pub elapsed_ms: u64,
}

impl SubagentEntry {
    pub fn new(kind: &str, name: Option<String>, text: String, is_error: bool) -> Self {
        Self {
            kind: kind.to_string(),
            name,
            text,
            is_error,
            input: None,
            elapsed_ms: 0,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SubagentRecord {
    pub id: String,
    pub agent_type: String,
    pub description: String,
    pub model: String,
    pub parent_id: String,
    pub status: String,
    pub started_at: String,
    pub duration_ms: u64,
    pub turns: usize,
    pub tool_calls: usize,
    pub thinking: String,
    pub report: String,
    pub entries: Vec<SubagentEntry>,
    /// The task the parent gave this subagent.
    #[serde(default)]
    pub prompt: String,
    /// Directory holding the subagent's saved `messages.json` once it ends.
    #[serde(default)]
    pub session_dir: String,
    /// What the other agents called it (`tools::tell`); empty for one they
    /// could not write to.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub called: String,
}

fn elapsed_since(started_at: &str) -> u64 {
    chrono::DateTime::parse_from_rfc3339(started_at)
        .map(|start| {
            (chrono::Utc::now() - start.with_timezone(&chrono::Utc))
                .num_milliseconds()
                .max(0) as u64
        })
        .unwrap_or(0)
}

pub struct AppState {
    pub mission: Mutex<Option<Mission>>,
    pub todos: Mutex<Vec<Value>>,
    pub tasks: Mutex<Vec<Value>>,
    pub next_task_id: AtomicU64,
    pub next_background_id: AtomicU64,
    pub background: Mutex<HashMap<String, BackgroundTask>>,
    pub checkpoints: Mutex<Vec<Checkpoint>>,
    /// Where the list above is kept, so a resumed session can still undo
    /// (the root session's; its subagents' changes are in it too).
    pub checkpoint_index: Mutex<Option<PathBuf>>,
    /// Shell commands the user answered a permission prompt about this
    /// session, and whether they allowed them: what Meccha may run itself
    /// as a check (`security::check_gate`).
    pub decided_commands: Mutex<HashMap<String, bool>>,
    /// Calls refused this turn because nobody could be asked (see
    /// `TurnResult::permission_denials`).
    pub denials: Mutex<Vec<crate::permissions::Denial>>,
    /// What was done this turn without asking, what is left for the person
    /// and what the agent settled by itself (`TurnResult::account`).
    pub account: crate::account::Book,
    pub read_files: Mutex<HashSet<PathBuf>>,
    /// What commands showed: a file may have been read that way too.
    pub shown: Mutex<fs_tools::Shown>,
    pub edited_files: Mutex<HashSet<PathBuf>>,
    pub edited_this_turn: Mutex<HashSet<PathBuf>>,
    pub subagents: Mutex<Vec<SubagentRecord>>,
    pub usage: Mutex<Usage>,
    pub loaded_tools: Mutex<HashSet<String>>,
    /// The real examples this session's work is held against (`crate::judge`).
    pub held: Mutex<Option<crate::judge::Held>>,
    /// What a search the person did not ask for must not say.
    pub own: Mutex<Option<crate::discreet::Own>>,
    /// What the agent asked to have looked up, to be told before its next step.
    pub look_up: Mutex<Option<crate::first_look::Looking>>,
    /// The request it would look things up for.
    pub look_about: Mutex<Option<Arc<crate::first_look::About>>>,
    /// The answer to words that are not sent yet.
    pub(crate) thought: Mutex<Option<crate::agent::thinks_ahead::Thought>>,
    /// Installed skills that wait for their part of the work.
    pub skills_due: Mutex<Vec<crate::skill_due::Due>>,
    /// Whether something should go into the brain.
    pub brain_due: Mutex<crate::brain::due::Due>,
    /// How the work looked the last time each part of it was looked at.
    pub looks: crate::look::Looks,
    /// What the call that runs now would hand back if it were stopped.
    pub so_far: so_far::SoFar,
    /// How long the work has gone on, and when it has to be over.
    pub clock: crate::clock::Clock,
    /// How earlier runs of a command went.
    pub runs: crate::again::Runs,
    /// Every agent's calls, to tell it when it goes in circles.
    pub calls: crate::again::Calls,
    /// Why something stood there that a call took out.
    pub reasons: crate::reason::Reasons,
    /// Shells that wait for the next command.
    pub ready: Mutex<Vec<ready::Ready>>,
    /// Something is to be made: what works on this machine is worth telling.
    pub making: std::sync::atomic::AtomicBool,
    /// Subagents started with `run_in_background` and their unread reports.
    pub background_agents: crate::swarm::BackgroundAgents,
    /// Helpers who joined unasked and have no share of the work: who goes to
    /// wait for them is asked first whether it has to.
    pub joined_unasked: Mutex<std::collections::HashSet<String>>,
    /// Helpers whose silence was told, and their last sign then (`agent::quiet`).
    pub silent: Mutex<HashMap<String, u64>>,
    /// The automatic review that runs beside the prompt (attended sessions).
    pub review: crate::agent::side_review::SideReview,
    pub tidy: crate::memory::tidy::Beside,
    /// What every tool call returned, for confirming evidence (see `evidence`).
    pub observations: Mutex<crate::evidence::ObservationLog>,
    /// Durable-memory bookkeeping: episode ids, command outcomes, taint.
    pub memory: crate::memory::SessionMemory,
    /// Daemon bookkeeping (waits, budget pace); empty outside the daemon.
    pub daemon: crate::daemon::AgentHooks,
    /// Organization bookkeeping (assignments, file scopes, cycle shifts);
    /// empty outside an organized mission.
    pub org: crate::org::OrgHooks,
    /// What the session saw, by origin, for the egress gate (`security`).
    pub security: crate::security::SessionSecurity,
    /// What the person wants kept to, for every agent of the session.
    pub rules: crate::rules::Register,
    /// Whether the person wants their camera open in this session.
    pub camera: watch::Yes,
    /// The web of what this work knows (`crate::brain`).
    pub brain: crate::brain::facts::Open,
    /// What may be attacked in this session (`crate::scope`).
    pub scope: crate::scope::Scopes,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            mission: Mutex::new(None),
            decided_commands: Mutex::new(HashMap::new()),
            denials: Mutex::new(Vec::new()),
            account: Default::default(),
            todos: Mutex::new(Vec::new()),
            tasks: Mutex::new(Vec::new()),
            next_task_id: AtomicU64::new(1),
            next_background_id: AtomicU64::new(1),
            background: Mutex::new(HashMap::new()),
            checkpoints: Mutex::new(Vec::new()),
            checkpoint_index: Mutex::new(None),
            read_files: Mutex::new(HashSet::new()),
            shown: Mutex::default(),
            edited_files: Mutex::new(HashSet::new()),
            edited_this_turn: Mutex::new(HashSet::new()),
            subagents: Mutex::new(Vec::new()),
            usage: Mutex::new(Usage::default()),
            loaded_tools: Mutex::new(HashSet::new()),
            held: Mutex::new(None),
            own: Mutex::new(None),
            look_up: Mutex::new(None),
            look_about: Mutex::new(None),
            thought: Mutex::new(None),
            skills_due: Mutex::default(),
            brain_due: Mutex::default(),
            looks: Default::default(),
            so_far: Default::default(),
            clock: Default::default(),
            runs: Default::default(),
            calls: Default::default(),
            reasons: Default::default(),
            ready: Default::default(),
            making: Default::default(),
            background_agents: crate::swarm::BackgroundAgents::default(),
            joined_unasked: Mutex::default(),
            silent: Mutex::new(HashMap::new()),
            review: Default::default(),
            tidy: Default::default(),
            observations: Mutex::new(crate::evidence::ObservationLog::default()),
            memory: crate::memory::SessionMemory::default(),
            daemon: crate::daemon::AgentHooks::default(),
            org: crate::org::OrgHooks::default(),
            security: crate::security::SessionSecurity::default(),
            brain: Default::default(),
            rules: Default::default(),
            camera: Default::default(),
            scope: Default::default(),
        }
    }
}

impl AppState {
    /// What of it is saved with the session.
    pub fn captured(&self) -> SessionState {
        SessionState {
            mission: self.mission.lock().unwrap().clone(),
            todos: self.todos.lock().unwrap().clone(),
            tasks: self.tasks.lock().unwrap().clone(),
            next_task_id: self.next_task_id.load(Ordering::SeqCst),
        }
    }

    pub fn mark_edited(&self, path: &PathBuf) {
        self.edited_files.lock().unwrap().insert(path.clone());
        self.edited_this_turn.lock().unwrap().insert(path.clone());
        sandbox::held::edited(path);
        self.seal_checkpoint(path);
    }

    /// Record what `path` is now as the outcome of its newest change.
    pub fn seal_checkpoint(&self, path: &std::path::Path) {
        let mut list = self.checkpoints.lock().unwrap();
        let Some(checkpoint) = list.iter_mut().rev().find(|c| c.path == path) else { return };
        checkpoint.after = Some(fingerprint(path));
        drop(list);
        save_checkpoints(self);
    }

    /// This turn's edited files still as Meccha left them. Taken before the
    /// hooks that follow a tool call: a formatter they run is part of the
    /// change, and [`Self::reseal_changed`] records it as such.
    pub fn sealed_edits(&self) -> Vec<(PathBuf, String)> {
        let edited = self.edited_this_turn_snapshot();
        let list = self.checkpoints.lock().unwrap();
        edited
            .into_iter()
            .filter_map(|path| {
                let after = list.iter().rev().find(|c| c.path == path)?.after.clone()?;
                (fingerprint(&path) == after).then_some((path, after))
            })
            .collect()
    }

    pub fn reseal_changed(&self, sealed: &[(PathBuf, String)]) {
        for (path, before) in sealed {
            if fingerprint(path) != *before {
                self.seal_checkpoint(path);
            }
        }
    }

    pub fn take_edited_this_turn(&self) -> Vec<PathBuf> {
        let mut guard = self.edited_this_turn.lock().unwrap();
        let mut out: Vec<PathBuf> = guard.drain().collect();
        out.sort();
        out
    }

    pub fn edited_this_turn_snapshot(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self.edited_this_turn.lock().unwrap().iter().cloned().collect();
        out.sort();
        out
    }

    pub fn clear_edited_this_turn(&self) {
        self.edited_this_turn.lock().unwrap().clear();
    }

    pub fn add_usage(&self, usage: &Usage) {
        self.usage.lock().unwrap().add_assign(usage);
    }

    pub fn total_usage(&self) -> Usage {
        self.usage.lock().unwrap().clone()
    }

    pub fn harness_state(&self) -> SessionState {
        SessionState {
            mission: self.mission.lock().unwrap().clone(),
            todos: self.todos.lock().unwrap().clone(),
            tasks: self.tasks.lock().unwrap().clone(),
            next_task_id: self.next_task_id.load(Ordering::SeqCst),
        }
    }

    pub fn has_subagent(&self, id: &str) -> bool {
        self.subagents.lock().unwrap().iter().any(|record| record.id == id)
    }

    pub fn prepare_subagent_resume(&self, id: &str, agent_type: &str, description: &str, model: &str) {
        let mut guard = self.subagents.lock().unwrap();
        if let Some(record) = guard.iter_mut().find(|record| record.id == id) {
            record.agent_type = agent_type.to_string();
            record.description = description.to_string();
            record.model = model.to_string();
            record.status = "running".to_string();
            record.started_at = chrono::Utc::now().to_rfc3339();
            record.duration_ms = 0;
            record.turns = 0;
            record.tool_calls = 0;
            record.thinking.clear();
            record.report.clear();
            record.entries.clear();
            record.prompt.clear();
        }
    }

    pub fn set_subagent_prompt(&self, id: &str, prompt: &str) {
        self.with_subagent(id, |record| record.prompt = prompt.to_string());
    }

    pub fn start_subagent(&self, record: SubagentRecord) {
        self.subagents.lock().unwrap().push(record);
    }

    /// Who hears what `session` was to hear: a helper that is done hears
    /// nothing any more, but the one who sent it does.
    pub fn hears(&self, session: &str) -> String {
        let all = self.subagents.lock().unwrap();
        let mut who = session;
        while let Some(done) = all.iter().find(|r| r.id == who && r.status != "running") {
            who = &done.parent_id;
        }
        who.to_string()
    }

    fn with_subagent<F: FnOnce(&mut SubagentRecord)>(&self, id: &str, update: F) {
        let mut guard = self.subagents.lock().unwrap();
        if let Some(record) = guard.iter_mut().find(|r| r.id == id) {
            update(record);
        }
    }

    pub fn append_subagent_thinking(&self, id: &str, text: &str) {
        self.with_subagent(id, |record| {
            record.thinking.push_str(text);
            keep_tail(&mut record.thinking, MAX_THINKING_BYTES);
            // Keep thinking interleaved with the rest of the trace too.
            if let Some(last) = record.entries.last_mut() {
                if last.kind == "thinking" {
                    last.text.push_str(text);
                    keep_tail(&mut last.text, MAX_ENTRY_BYTES);
                    return;
                }
            }
            let mut entry = SubagentEntry::new("thinking", None, text.to_string(), false);
            entry.elapsed_ms = elapsed_since(&record.started_at);
            record.entries.push(entry);
            bound_trace(record, LIVE_TRACE_BYTES);
        });
    }

    pub fn break_subagent_thinking(&self, id: &str) {
        self.with_subagent(id, |record| {
            if !record.thinking.is_empty() && !record.thinking.ends_with('\n') {
                record.thinking.push('\n');
            }
        });
    }

    pub fn append_subagent_text(&self, id: &str, text: &str) {
        self.with_subagent(id, |record| {
            if let Some(last) = record.entries.last_mut() {
                if last.kind == "text" && !last.is_error {
                    last.text.push_str(text);
                    keep_tail(&mut last.text, MAX_ENTRY_BYTES);
                    return;
                }
            }
            let mut entry = SubagentEntry::new("text", None, text.to_string(), false);
            entry.elapsed_ms = elapsed_since(&record.started_at);
            record.entries.push(entry);
            bound_trace(record, LIVE_TRACE_BYTES);
        });
    }

    pub fn record_subagent_entry(&self, id: &str, mut entry: SubagentEntry) {
        self.with_subagent(id, |record| {
            if entry.elapsed_ms == 0 {
                entry.elapsed_ms = elapsed_since(&record.started_at);
            }
            keep_tail(&mut entry.text, MAX_ENTRY_BYTES);
            record.entries.push(entry);
            bound_trace(record, LIVE_TRACE_BYTES);
        });
    }

    /// Mark a subagent that never reported back (its turn was interrupted).
    pub fn abandon_subagent(&self, id: &str) {
        // Every subagent exit passes here (its guard): its browser tab goes.
        browser::release_client(id);
        self.with_subagent(id, |record| {
            if record.status == "running" {
                record.status = "interrupted".to_string();
                record.duration_ms = elapsed_since(&record.started_at);
            }
        });
    }

    pub fn increment_subagent_tools(&self, id: &str) {
        self.with_subagent(id, |record| record.tool_calls += 1);
    }

    pub fn finish_subagent(
        &self,
        id: &str,
        status: &str,
        report: String,
        duration_ms: u64,
        turns: usize,
    ) {
        self.with_subagent(id, |record| {
            record.status = status.to_string();
            record.report = report;
            record.duration_ms = duration_ms;
            record.turns = turns;
            bound_trace(record, FINISHED_TRACE_BYTES);
        });
        // Across a weeks-long session thousands of subagents finish: once
        // their traces outgrow the budget, the oldest are dropped from
        // memory (their transcripts stay on disk).
        let mut guard = self.subagents.lock().unwrap();
        let mut total: usize = guard.iter().map(trace_bytes).sum();
        for record in guard.iter_mut() {
            if total <= ALL_TRACES_BYTES {
                break;
            }
            if record.status == "running" {
                continue;
            }
            let before = trace_bytes(record);
            bound_trace(record, 0);
            total -= before - trace_bytes(record);
        }
    }
}

/// In-memory budgets for subagent traces (the viewer's live view). Full
/// transcripts are saved with each subagent; memory keeps the recent part.
const MAX_ENTRY_BYTES: usize = 256 * 1024;
const MAX_THINKING_BYTES: usize = 256 * 1024;
const LIVE_TRACE_BYTES: usize = 8 * 1024 * 1024;
const FINISHED_TRACE_BYTES: usize = 1024 * 1024;
const ALL_TRACES_BYTES: usize = 64 * 1024 * 1024;
const TRIM_MARKER: &str = "earlier trace entries are not kept in memory";

/// Drop the head of `text` so at most `max` bytes (on a char boundary) remain.
fn keep_tail(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut cut = text.len() - max;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    text.drain(..cut);
}

fn trace_bytes(record: &SubagentRecord) -> usize {
    record.thinking.len() + record.entries.iter().map(|e| e.text.len() + 64).sum::<usize>()
}

/// Drop the oldest trace entries until the trace fits `max` bytes, keeping
/// the newest entry and a marker that counts what was dropped.
fn bound_trace(record: &mut SubagentRecord, max: usize) {
    if trace_bytes(record) <= max {
        return;
    }
    let has_marker = record
        .entries
        .first()
        .map(|e| e.kind == "notice" && e.text.contains(TRIM_MARKER))
        .unwrap_or(false);
    let mut dropped: usize = if has_marker {
        record.entries[0]
            .text
            .trim_start_matches('…')
            .split_whitespace()
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    } else {
        0
    };
    let first = usize::from(has_marker);
    keep_tail(&mut record.thinking, max.min(MAX_THINKING_BYTES) / 4);
    let mut total = trace_bytes(record);
    let mut remove = 0;
    while total > max && first + remove + 1 < record.entries.len() {
        total -= record.entries[first + remove].text.len() + 64;
        remove += 1;
    }
    if remove == 0 {
        return;
    }
    record.entries.drain(first..first + remove);
    dropped += remove;
    let marker = SubagentEntry::new(
        "notice",
        None,
        format!("… {dropped} {TRIM_MARKER} (the full transcript is saved with the subagent)"),
        false,
    );
    if has_marker {
        record.entries[0] = marker;
    } else {
        record.entries.insert(0, marker);
    }
}

#[derive(Clone)]
pub struct ToolContext {
    pub cwd: PathBuf,
    pub config_dir: PathBuf,
    pub session_dir: PathBuf,
    pub session_id: String,
    pub runtime: Arc<Runtime>,
    pub permissions: Arc<PermissionEngine>,
    pub state: Arc<AppState>,
    pub depth: usize,
    pub prompter: Arc<dyn Prompter>,
    pub interactive: bool,
    pub event_tx: Option<UnboundedSender<AgentEvent>>,
    /// The model itself made this call: one that takes long may go on in the
    /// background. A program or another tool that called needs the result.
    pub long_goes_on: bool,
    /// What follows of a call that runs while it is written.
    pub steps: Option<Steps>,
    /// The id of the model's call that runs; empty outside one.
    pub call: String,
    /// The tools of the agent that searches; none where nobody does.
    pub can: Option<Arc<find::Can>>,
}

pub type Steps = Arc<Mutex<Option<std::sync::mpsc::Receiver<meccha_desk::hands::Next>>>>;

impl ToolContext {
    /// A live mission nobody is attending.
    pub fn unattended_mission(&self) -> bool {
        let mission = self.state.mission.lock().unwrap_or_else(|p| p.into_inner());
        mission.as_ref().filter(|m| m.is_live()).is_some_and(|m| self.runtime.unattended || m.ext.unattended)
    }
    /// A helper that judges, and is told nothing that others concluded.
    pub fn judges_alone(&self) -> bool {
        self.depth > 0 && self.state.org.judges_alone(&self.session_id)
    }
}

/// Bring a tool call's arguments in line with the tool's JSON Schema where
/// the intent is unambiguous: `"true"`/`"False"` for a boolean, `"30"` for a
/// number, a number for a text (what is to be typed is `25`), a JSON-encoded
/// string for an object or array. Models (and
/// servers' tool parsers) often send such strings; reading them as missing
/// silently changes what the call does. Anything that doesn't convert
/// cleanly is left as it was, for the tool to report.
pub fn coerce_to_schema(value: &mut Value, schema: &Value) {
    let kind = match schema.get("type") {
        Some(Value::String(t)) => Some(t.as_str()),
        Some(Value::Array(types)) => types.iter().filter_map(|t| t.as_str()).find(|t| *t != "null"),
        _ => None,
    };
    if let Value::String(text) = value {
        let trimmed = text.trim();
        let converted = match kind {
            Some("boolean") => match trimmed.to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => Some(Value::Bool(true)),
                "false" | "no" | "0" => Some(Value::Bool(false)),
                _ => None,
            },
            Some("integer") => trimmed.parse::<i64>().ok().map(Value::from),
            Some("number") => trimmed.parse::<f64>().ok().and_then(|n| serde_json::Number::from_f64(n)).map(Value::Number),
            Some("object") => serde_json::from_str::<Value>(trimmed).ok().filter(Value::is_object),
            Some("array") => serde_json::from_str::<Value>(trimmed).ok().filter(Value::is_array),
            _ => None,
        };
        if let Some(converted) = converted {
            *value = converted;
        }
    }
    if value.is_number() && schema["type"] == "string" {
        *value = Value::String(value.to_string());
    }
    match value {
        Value::Object(map) => {
            if let Some(Value::Object(props)) = schema.get("properties") {
                if let Some((sent, meant)) = misnamed(map, props, &schema["required"]) {
                    if let Some(child) = map.remove(&sent) {
                        map.insert(meant, child);
                    }
                }
                for (key, child) in map.iter_mut() {
                    if let Some(child_schema) = props.get(key) {
                        coerce_to_schema(child, child_schema);
                    }
                }
            }
        }
        Value::Array(items) => {
            if let Some(item_schema) = schema.get("items") {
                for item in items {
                    coerce_to_schema(item, item_schema);
                }
            }
        }
        _ => {}
    }
}

/// The one argument sent under a name the tool does not know, and the one
/// required argument that is missing, where they can only be the same: both
/// alone, of one kind, and with a word in common (`new_text`, `new_string`),
/// or what was sent is one of the words the missing one can be.
fn misnamed(map: &serde_json::Map<String, Value>, props: &serde_json::Map<String, Value>, required: &Value) -> Option<(String, String)> {
    let mut missing = required.as_array()?.iter().filter_map(Value::as_str).filter(|k| !map.contains_key(*k));
    let mut unknown = map.iter().filter(|(k, _)| !props.contains_key(*k));
    let (Some(meant), None, Some((sent, value)), None) = (missing.next(), missing.next(), unknown.next(), unknown.next()) else { return None };
    let kind = match value {
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        _ => return None,
    };
    let words = |name: &str| name.to_lowercase().split('_').filter(|w| !w.is_empty()).map(String::from).collect::<Vec<_>>();
    let shared = words(sent).iter().any(|w| words(meant).contains(w));
    let prop = props.get(meant)?;
    let one_of_its_words = prop["enum"].as_array().is_some_and(|all| all.contains(value));
    ((shared || one_of_its_words) && prop["type"] == kind).then(|| (sent.clone(), meant.to_string()))
}

/// `2310` → `2,310`.
pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A head-and-tail view of long text in whole lines, with the omitted
/// line range named so the rest can be paged in from a saved copy.
pub struct LinePreview {
    pub text: String,
    /// Lines `1..=head_lines` are shown, then `tail_from + 1..=total_lines`.
    pub head_lines: usize,
    pub tail_from: usize,
    pub total_lines: usize,
}

impl LinePreview {
    pub fn omitted(&self) -> bool {
        self.tail_from > self.head_lines
    }
}

/// The longest wait a call may ask for, in seconds: a month, so that adding
/// it to a clock never overflows. How long to wait is the model's to say; a
/// wait ends at once when the person writes.
pub const LONGEST_WAIT: u64 = 30 * 24 * 3600;

/// `Err` says why this machine cannot keep one more program open beside the
/// `open` ones: what it holds in memory decides, not a number.
pub fn room_for_one_more(open: usize) -> Result<(), String> {
    match free_memory() {
        Some(free) if free < 512 << 20 => Err(format!("This machine has only {} of memory left", human_bytes(free))),
        None if open >= 64 => Err(format!("{open} are open")),
        _ => Ok(()),
    }
}

/// Bytes of memory free on this machine, where the system says it.
pub fn free_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb: u64 = text.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?.split_whitespace().next()?.parse().ok()?;
    Some(kb * 1024)
}

/// About `max_chars` of `text`: whole lines from the start (three
/// quarters) and the end (a quarter), each line cut to a quarter of the
/// budget, with `[… lines A–B omitted …]` between them. Line numbers are
/// those Read uses for the same text.
pub fn line_preview(text: &str, max_chars: usize) -> LinePreview {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let line_cap = (max_chars / 4).max(200);
    let clip = |line: &str| -> String {
        let count = line.chars().count();
        if count <= line_cap {
            line.to_string()
        } else {
            let head: String = line.chars().take(line_cap).collect();
            format!("{head}… [line cut: {} chars]", thousands(count))
        }
    };
    let mut head = String::new();
    let mut shown = 0;
    while shown < total {
        let row = clip(lines[shown]);
        if shown > 0 && head.len() + row.len() + 1 > max_chars * 3 / 4 {
            break;
        }
        head.push_str(&row);
        head.push('\n');
        shown += 1;
    }
    let mut tail_rows: Vec<String> = Vec::new();
    let mut tail_from = total;
    let mut used = 0;
    while tail_from > shown {
        let row = clip(lines[tail_from - 1]);
        if !tail_rows.is_empty() && used + row.len() + 1 > max_chars / 4 {
            break;
        }
        used += row.len() + 1;
        tail_rows.push(row);
        tail_from -= 1;
    }
    tail_rows.reverse();
    let mut out = head;
    if tail_from > shown {
        out.push_str(&format!("\n[… lines {}–{} omitted …]\n\n", thousands(shown + 1), thousands(tail_from)));
    }
    out.push_str(&tail_rows.join("\n"));
    LinePreview { text: out.trim_end().to_string(), head_lines: shown, tail_from, total_lines: total }
}

pub fn truncate_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let head: String = text.chars().take(max_chars * 3 / 4).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(max_chars / 4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!(
        "{head}\n\n[... {count} chars total; {} chars omitted ...]\n\n{tail}",
        count - head.chars().count() - tail.chars().count()
    )
}

pub fn checkpoint_file(ctx: &ToolContext, path: &std::path::Path) -> anyhow::Result<()> {
    let made_dir = path.ancestors().skip(1).take_while(|d| !d.as_os_str().is_empty() && !d.exists()).last().map(PathBuf::from);
    let existed = path.is_file();
    let backup = if existed {
        let dir = ctx.session_dir.join("checkpoints");
        fs::create_dir_all(&dir)?;
        // A name of its own: edits running side by side, and a session
        // resumed later, never write over another's backup.
        let backup_path = dir.join(format!("checkpoint-{}.bak", uuid::Uuid::new_v4().simple()));
        fs::copy(path, &backup_path)?;
        Some(backup_path)
    } else {
        None
    };
    ctx.state.checkpoints.lock().unwrap().push(Checkpoint {
        path: path.to_path_buf(),
        backup,
        existed,
        created_at: chrono::Utc::now().to_rfc3339(),
        made_dir,
        ..Default::default()
    });
    save_checkpoints(&ctx.state);
    Ok(())
}

/// Files up to this size are compared by content, larger ones by size and
/// modification time.
const FINGERPRINT_BYTES: u64 = 16 * 1024 * 1024;

/// What a file is right now: its content (or, when large, its size and
/// time), or that there is none.
pub fn fingerprint(path: &std::path::Path) -> String {
    let Ok(meta) = fs::metadata(path) else { return "absent".into() };
    if meta.len() <= FINGERPRINT_BYTES {
        if let Ok(bytes) = fs::read(path) {
            return crate::evidence::sha256_hex(&bytes);
        }
    }
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{}:{modified}", meta.len())
}

/// Write the session's list of file changes beside their backups.
pub fn save_checkpoints(state: &AppState) {
    let Some(index) = state.checkpoint_index.lock().unwrap().clone() else { return };
    let list = state.checkpoints.lock().unwrap();
    if list.is_empty() && !index.exists() {
        return;
    }
    if let Some(dir) = index.parent() {
        let _ = fs::create_dir_all(dir);
        crate::daemon::janitor::copies::hold(dir);
    }
    if let Ok(text) = serde_json::to_vec(&*list) {
        let _ = crate::durable::write_atomic(&index, &text, Some(0o600));
    }
}

/// Make `session_dir` the session whose file changes this state tracks,
/// with those an earlier run of it made.
pub fn open_checkpoints(state: &AppState, session_dir: &std::path::Path) {
    let index = session_dir.join("checkpoints").join("index.json");
    if index.exists() {
        crate::daemon::janitor::copies::hold(session_dir);
    }
    let list: Vec<Checkpoint> = fs::read(&index).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    *state.checkpoints.lock().unwrap() = list;
    *state.checkpoint_index.lock().unwrap() = Some(index);
}

/// Undo the newest file change. `force` also undoes one whose file changed
/// since, keeping a copy of what it replaces.
pub fn undo_last_checkpoint(ctx: &ToolContext, force: bool) -> anyhow::Result<Undone> {
    let newest = newest_changes(&ctx.state.checkpoints.lock().unwrap(), 1);
    revert_checkpoints(ctx, newest, force)
}

/// Roll back the last `count` file mutations, newest first. A file that
/// changed after Meccha's edit is left alone.
pub fn rewind_checkpoints(ctx: &ToolContext, count: usize) -> anyhow::Result<Undone> {
    let newest = newest_changes(&ctx.state.checkpoints.lock().unwrap(), count.max(1));
    revert_checkpoints(ctx, newest, false)
}

/// Roll back the newest `entries` of the list, whatever they are.
pub fn rewind_entries(ctx: &ToolContext, entries: usize) -> anyhow::Result<Undone> {
    revert_checkpoints(ctx, entries, false)
}

/// A change leaves the list only once it is undone: one left alone, or that
/// failed (a read-only file), can be tried again.
fn revert_checkpoints(ctx: &ToolContext, count: usize, force: bool) -> anyhow::Result<Undone> {
    let mut done = Undone::default();
    let mut failed = None;
    // Files as a command left them, whose content before it is lost: an
    // older copy is still better, and nobody else's change is in the way.
    let mut as_left: HashSet<PathBuf> = HashSet::new();
    {
        let mut list = ctx.state.checkpoints.lock().unwrap();
        let start = list.len().saturating_sub(count);
        for index in (start..list.len()).rev() {
            let path = list[index].path.clone();
            match restore_checkpoint(&list[index], &ctx.session_dir, force || as_left.contains(&path), &mut done.copies) {
                Ok(step) => {
                    match step {
                        Reverted::Lost(..) if !list[index].aside && list[index].after.as_ref() == Some(&fingerprint(&path)) => {
                            as_left.insert(path);
                        }
                        Reverted::Restored(_) | Reverted::Removed(_) => done.steps.retain(|s| !matches!(s, Reverted::Lost(p, _) if *p == path)),
                        _ => {}
                    }
                    if !matches!(step, Reverted::Kept(_)) {
                        list.remove(index);
                    }
                    done.steps.push(step);
                }
                Err(err) => {
                    failed = Some(err.context(format!("cannot restore {}", meccha_sys::path::shown(&list[index].path))));
                    break;
                }
            }
        }
    }
    save_checkpoints(&ctx.state);
    // Old files beside newer ones: a build folder like that misleads the next
    // build.
    let back: Vec<PathBuf> = done.steps.iter().filter_map(|s| if let Reverted::Restored(p) = s { Some(p.clone()) } else { None }).collect();
    for step in &mut done.steps {
        if let Reverted::Lost(folder, why) = step {
            let mixed = back.iter().filter(|p| **p != *folder && p.starts_with(&*folder)).count();
            if mixed > 0 && *folder != ctx.cwd {
                why.push_str(&format!("; {mixed} deleted file{} came back beside that: if something is built there, build it again from clean", if mixed == 1 { "" } else { "s" }));
            }
        }
    }
    match failed {
        None => Ok(done),
        Some(err) if done.steps.is_empty() => Err(err),
        Some(err) => Err(err.context(format!("{done}\nThen stopped"))),
    }
}

pub fn list_checkpoints(ctx: &ToolContext) -> String {
    let checkpoints = ctx.state.checkpoints.lock().unwrap();
    if checkpoints.is_empty() {
        return "No file checkpoints in this session.".to_string();
    }
    let mut lines = vec![format!("File checkpoints ({}):", checkpoints.len())];
    for (index, checkpoint) in checkpoints.iter().enumerate().rev() {
        lines.push(format!(
            "- #{} {} ({})",
            index + 1,
            meccha_sys::path::shown(&checkpoint.path),
            if checkpoint.lost.is_some() { "cannot be brought back" } else if checkpoint.existed { "restore previous" } else { "remove created" }
        ));
    }
    lines.join("\n")
}

fn restore_checkpoint(checkpoint: &Checkpoint, session_dir: &std::path::Path, force: bool, copies: &mut Vec<(PathBuf, PathBuf)>) -> anyhow::Result<Reverted> {
    let path = &checkpoint.path;
    if let Some(why) = &checkpoint.lost {
        return Ok(Reverted::Lost(path.clone(), why.clone()));
    }
    if checkpoint.git {
        return crate::security::rewind::git::restore(checkpoint, &session_dir.join("checkpoints").join("replaced"), force, copies);
    }
    if checkpoint.folder {
        if path.exists() {
            return Ok(Reverted::Gone(path.clone()));
        }
        fs::create_dir_all(path)?;
        return Ok(Reverted::Restored(path.clone()));
    }
    // A folder a command made and left empty: it goes if it still is.
    if checkpoint.during_command && !checkpoint.existed && path.is_dir() {
        if fs::remove_dir(path).is_err() {
            return Ok(Reverted::Kept(path.clone()));
        }
        remove_made_dirs(checkpoint);
        return Ok(Reverted::Removed(path.clone()));
    }
    let now = fingerprint(path);
    let backup = match &checkpoint.backup {
        Some(backup) if crate::security::rewind::holds(backup) => Some(backup),
        _ if checkpoint.existed => return Ok(Reverted::Lost(path.clone(), "the copy from before is gone".into())),
        _ => None,
    };
    let target = backup.map_or_else(|| "absent".to_string(), |b| fingerprint(b));
    let ours = checkpoint.after.as_ref() == Some(&now);
    if now != "absent" && now != target && (!ours || checkpoint.during_command) {
        if !ours && !force {
            return Ok(Reverted::Kept(path.clone()));
        }
        let dir = session_dir.join("checkpoints").join("replaced");
        fs::create_dir_all(&dir)?;
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%3f");
        // Two files of one name in one undo each get their own copy.
        let copy = (0..).map(|n| dir.join(format!("{stamp}-{n}-{name}"))).find(|p| !p.exists()).unwrap_or_default();
        fs::copy(path, &copy)?;
        copies.push((path.clone(), copy));
    }
    match backup {
        Some(backup) => {
            // Only who may use it changed: it may not be writable now.
            if now != target || path.is_symlink() {
                crate::security::rewind::put_back(backup, path)?;
            }
            #[cfg(unix)]
            if let Some(mode) = checkpoint.mode {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
            }
            Ok(Reverted::Restored(path.clone()))
        }
        None if path.exists() => {
            fs::remove_file(path)?;
            remove_made_dirs(checkpoint);
            Ok(Reverted::Removed(path.clone()))
        }
        None => Ok(Reverted::Gone(path.clone())),
    }
}

/// The folders made for a file go with it, those with nothing else in them.
fn remove_made_dirs(checkpoint: &Checkpoint) {
    let Some(top) = &checkpoint.made_dir else { return };
    for dir in checkpoint.path.ancestors().skip(1).take_while(|d| d.starts_with(top)) {
        if fs::remove_dir(dir).is_err() {
            break;
        }
    }
}

/// The commands the agent of `session_dir` left running, a line each.
pub fn still_running(state: &AppState, session_dir: &Path) -> Vec<String> {
    let here = session_dir.join("background");
    let mut tasks: Vec<BackgroundTask> = state.background.lock().unwrap().values().filter(|t| t.output_path.parent() == Some(&here) && t.status.lock().unwrap().as_str() == "running").cloned().collect();
    tasks.sort_by_key(|t| t.id.trim_start_matches("bg_").parse::<u64>().unwrap_or(u64::MAX));
    tasks.iter().map(|t| format!("- {} {} (output: {})", t.id, truncate_text(t.command.lines().next().unwrap_or(""), 200), meccha_sys::path::shown(&t.output_path))).collect()
}

pub fn list_background_tasks(state: &AppState) -> String {
    let mut tasks: Vec<BackgroundTask> = state.background.lock().unwrap().values().cloned().collect();
    tasks.sort_by_key(|t| t.id.trim_start_matches("bg_").parse::<u64>().unwrap_or(u64::MAX));
    if tasks.is_empty() {
        return "No background tasks.".to_string();
    }
    let mut lines = vec!["Background tasks:".to_string()];
    for task in tasks {
        let status = task.status.lock().unwrap().clone();
        lines.push(format!(
            "- {} [{}] {} (output: {})",
            task.id,
            status,
            task.command,
            meccha_sys::path::shown(&task.output_path)
        ));
    }
    lines.join("\n")
}

/// Run one tool call.
///
/// The future is boxed here, and wherever else a large `async fn` is awaited
/// from other modules (the `_unboxed` functions), to keep builds fast: an
/// optimized build compiles an async body again in every codegen unit that
/// polls it by value, along with all it awaits by value. Behind `dyn` it is
/// compiled once, in its own module.
pub fn execute_tool<'a>(ctx: &'a ToolContext, name: &'a str, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(execute_tool_unboxed(ctx, name, input))
}

async fn execute_tool_unboxed(ctx: &ToolContext, name: &str, input: &Value) -> ToolOutcome {
    let mut value = if input.is_object() {
        input.clone()
    } else {
        json!({})
    };
    let unknown = names::leave_out_unknown(name, &mut value);
    // The security layer (src/security): a snapshot before a shell command
    // that may change files (rewind covers it), stand-ins swapped back for
    // real values in tools that act, and secrets in the output replaced by
    // stand-ins before anyone sees it.
    let run = crate::security::before_tool(ctx, name, &value);
    let writing = crate::abilities::before(ctx, name, &run);
    let for_all = (name == "Bash").then(|| crate::abilities::for_all(ctx));
    let taken = crate::reason::before(ctx, name, &run);
    crate::input::hold_if_exiting().await;
    let mut outcome = dispatch_tool(ctx, name, &run).await;
    crate::input::hold_if_exiting().await;
    if name == "Bash" {
        crate::security::rewind::after_bash(ctx);
        outcome.output.extend(crate::abilities::strangers(ctx));
    }
    if let Some(before) = for_all {
        outcome.output.push_str(&crate::abilities::came(ctx, &before));
    }
    if let Some(writing) = writing.filter(|_| !outcome.is_error) {
        outcome.output.push_str(&writing.done(ctx));
    }
    crate::security::after_tool(&mut outcome);
    if !unknown.is_empty() {
        outcome.output.push_str(&format!("\n({name} takes no `{}`: left out of this call.)", unknown.join("`, `")));
    }
    // Instructions, note pointers and error recall the call made relevant
    // (worked out before the call is recorded, so recall never cites it).
    let attached = crate::memory::jit::attachments(ctx, name, &value, &outcome);
    crate::memory::observe_tool(ctx, name, &value, &outcome);
    let mended = ctx.state.memory.take_mended();
    if mended {
        outcome.output.extend(crate::abilities::mended(&ctx.runtime));
    }
    if !outcome.is_error {
        outcome.output.extend(crate::brain::due::after(ctx, name, &value, mended));
    }
    if let Some(text) = attached {
        outcome.output.push_str(&text);
    }
    outcome.output.extend(crate::reason::after(ctx, taken.filter(|_| !outcome.is_error)).await);
    if matches!(name, "Bash" | "BashOutput") {
        ctx.state.shown.lock().unwrap().note(format!("{}\n{}", value["command"].as_str().unwrap_or(""), outcome.output));
    }
    outcome
}

/// A look at files, on a thread of its own: those of one answer go side by
/// side, and the screen goes on meanwhile.
async fn aside(ctx: &ToolContext, value: Value, look: fn(&ToolContext, &Value) -> ToolOutcome) -> ToolOutcome {
    let ctx = ctx.clone();
    tokio::task::spawn_blocking(move || look(&ctx, &value)).await.unwrap_or_else(|why| ToolOutcome::err(format!("The look at it broke off: {why}")))
}

async fn dispatch_tool(ctx: &ToolContext, name: &str, value: &Value) -> ToolOutcome {
    let value = value.clone();
    // A specialist's or task's file scope (organizations only; a map lookup
    // otherwise).
    if matches!(name, "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "SymbolEdit") {
        if let Some(raw) = value.get("file_path").or_else(|| value.get("notebook_path")).and_then(|v| v.as_str()) {
            if let Some(refused) = crate::org::check_write(&ctx.state, &ctx.session_id, &resolve(ctx, raw)) {
                return ToolOutcome::err(refused);
            }
        }
    }
    match name {
        "Read" => match value["file_path"].as_str().map(|p| crate::config::resolve_user_path(p, &ctx.cwd)).filter(|p| p.is_file()) {
            Some(path) if watch::unfolds(&path) => watch::open(ctx, &path).await,
            Some(path) if pages::reads(&path) => pages::open(ctx, &path, &value).await,
            // Asked for by line, one that is text is read as text.
            Some(path) if solid::reads(&path) && value["offset"].is_null() && value["limit"].is_null() => solid::open(ctx, &path, &value).await,
            _ => aside(ctx, value, fs_tools::read_file).await,
        },
        "MemorySearch" => crate::memory::tool::memory_search(ctx, &value),
        "Memory" => crate::memory::tool::memory_tool(ctx, &value),
        "History" => crate::memory::history::history_tool(ctx, &value),
        "CodeMap" => crate::memory::codemap::codemap_tool(ctx, &value),
        "FieldNotes" => crate::fieldnotes::run(ctx, &value),
        // With post-edit checks (placeholders, whitespace, format, diagnostics).
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => crate::code::checks::edit_tool(ctx, name, &value).await,
        "Glob" => aside(ctx, value, fs_tools::glob_files).await,
        "Grep" => aside(ctx, value, fs_tools::grep_files).await,
        // `apply_patch <<'EOF'` from models trained on the shell form.
        "Bash" if value.get("command").and_then(|v| v.as_str()).and_then(crate::code::patch::from_shell_command).is_some() => {
            crate::code::patch::apply(ctx, value["command"].as_str().unwrap_or("")).await
        }
        "Bash" => shell::run_bash(ctx, &value).await,
        "WebFetch" => web::web_fetch(ctx, &value).await,
        "WebSearch" => web::web_search(ctx, &value).await,
        "Browser" => browser::browser_tool(ctx, &value).await,
        // In the daemon, subagents run under the restart policy.
        "Agent" if ctx.state.daemon.in_daemon() => {
            crate::daemon::supervisor::run_subagent_supervised(ctx, &value, crate::daemon::supervisor::DEFAULT_WINDOW_SECS).await
        }
        "Agent" if worktree::wants_isolation(&value) => worktree::run_isolated(ctx, &value).await,
        "Agent" => {
            // Box the recursive subagent call so the future has a finite size.
            // Boxed as `dyn Future + Send` (see `run_subagent_boxed`).
            let fut = agent::run_helper_boxed(ctx, &value);
            match fut.await {
                Ok(output) => ToolOutcome::ok(output),
                Err(err) => ToolOutcome::err(format!("Subagent failed: {err:#}")),
            }
        }
        "TodoWrite" => handle_todo_write(ctx, &value),
        "TaskCreate" => handle_task_create(ctx, &value),
        "TaskGet" => handle_task_get(ctx, &value),
        "TaskList" => handle_task_list(ctx),
        "TaskUpdate" => handle_task_update(ctx, &value),
        "TaskStop" => handle_task_stop(ctx, &value),
        "AgentWait" => ToolOutcome::ok(agent::agent_wait(ctx, &value).await),
        tell::TOOL => tell::tell(ctx, &value).await,
        "GoalUpdate" => handle_goal_update(ctx, &value).await,
        "BashOutput" => handle_bash_output(ctx, &value).await,
        "Skill" => handle_skill(ctx, &value).await,
        "AskUserQuestion" => ask::ask_user(ctx, &value).await,
        "Wait" => crate::daemon::wake::wait_tool(ctx, &value).await,
        "Board" => crate::org::board_tool(ctx, &value).await,
        "Talk" => crate::talk::tool::talk_tool(ctx, &value).await,
        "Consult" => crate::org::consult::consult_tool(ctx, &value).await,
        // The plan would wait for a yes.
        "EnterPlanMode" if ctx.permissions.full_autonomy() => ToolOutcome::ok(format!("{} So no plan waits for a yes: look around as far as you need, decide the plan yourself and carry it out.", crate::account::UNASKED)),
        "EnterPlanMode" => {
            ctx.permissions.enter_plan();
            ToolOutcome::ok(
                "Plan mode is now on. Explore and produce a concrete plan. Do not edit files or run mutating commands. When the plan is ready, call ExitPlanMode.",
            )
        }
        "ExitPlanMode" => {
            if ctx.permissions.current_mode() != PermissionMode::Plan {
                ToolOutcome::ok("Plan mode is not active. Continue with implementation.")
            } else {
                ctx.permissions.set_mode(PermissionMode::Default);
                ToolOutcome::ok("Plan approved. Plan mode is off. You can now implement the plan.")
            }
        }
        "ToolSearch" => handle_tool_search(ctx, &value),
        "ListMcpResourcesTool" => {
            let filter = value.get("server").and_then(|v| v.as_str());
            match ctx.runtime.mcp.list_resources(filter).await {
                Ok(text) => ToolOutcome::ok(text),
                Err(err) => ToolOutcome::err(format!("{err:#}")),
            }
        }
        "ReadMcpResourceTool" => {
            let server = value.get("server").and_then(|v| v.as_str()).unwrap_or("");
            let uri = value.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            if server.is_empty() || uri.is_empty() {
                ToolOutcome::err("ReadMcpResourceTool requires 'server' and 'uri'.")
            } else {
                match ctx.runtime.mcp.read_resource(server, uri, &ctx.session_dir.join("tool-output")).await {
                    Ok(outcome) => outcome,
                    Err(err) => ToolOutcome::err(format!("{err:#}")),
                }
            }
        }
        other if registry::find(other).is_some() => registry::dispatch(ctx, registry::find(other).unwrap(), &value).await,
        other if crate::mcp::McpManager::is_mcp_tool(other) => {
            match ctx.runtime.mcp.call_tool(other, &value, &ctx.session_dir.join("tool-output")).await {
                Ok(outcome) => outcome,
                Err(err) => ToolOutcome::err(format!("{err:#}")),
            }
        }
        other => ToolOutcome::err(unknown_tool(ctx, other).unwrap_or_else(|| format!("Tool '{other}' cannot run here."))),
    }
}

/// Why `name` cannot run, when no tool has that name. Checked before anyone
/// is asked to approve the call.
pub fn unknown_tool(ctx: &ToolContext, name: &str) -> Option<String> {
    let known = builtin_tools().iter().any(|def| def.name == name)
        || registry::find(name).is_some()
        || (crate::mcp::McpManager::is_mcp_tool(name) && ctx.runtime.mcp.has_tool(name));
    if !known && crate::mcp::McpManager::is_mcp_tool(name) {
        return Some(ctx.runtime.mcp.why_not(name));
    }
    (!known).then(|| {
        format!(
            "Unknown tool '{name}'. Call one of the tools in your tool list by its exact name; MCP tools that are not loaded yet can be found with ToolSearch."
        )
    })
}

fn handle_todo_write(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(todos) = input.get("todos").and_then(|v| v.as_array()) else {
        return ToolOutcome::err("TodoWrite requires a 'todos' array, e.g. {\"todos\": [{\"content\": \"Run the tests\", \"status\": \"pending\", \"activeForm\": \"Running the tests\"}]}.");
    };
    for (index, todo) in todos.iter().enumerate() {
        if todo.get("content").and_then(|v| v.as_str()).map(str::trim).unwrap_or("").is_empty() {
            return ToolOutcome::err(format!("Todo item {index} needs non-empty 'content'."));
        }
        let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(status, "pending" | "in_progress" | "completed") {
            return ToolOutcome::err(format!(
                "Todo item {index} has invalid status '{status}' (use pending, in_progress, completed)."
            ));
        }
    }
    *ctx.state.todos.lock().unwrap() = todos.clone();
    // A mission's next steps are this same list.
    if ctx.depth == 0 {
        if let Some(mission) = ctx.state.mission.lock().unwrap().as_mut().filter(|m| m.is_live()) {
            mission.next_steps = todos.iter().filter(|t| t["status"] != "completed").filter_map(|t| t["content"].as_str().map(str::to_string)).collect();
        }
    }
    let _ = persist_state(ctx);
    let mut lines = vec![format!("Updated {} todos:", todos.len())];
    for todo in todos {
        let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
        let box_mark = match status {
            "completed" => "[x]",
            "in_progress" => "[~]",
            _ => "[ ]",
        };
        lines.push(format!(
            "{} {}",
            box_mark,
            todo.get("content").and_then(|v| v.as_str()).unwrap_or("")
        ));
    }
    ToolOutcome::ok(lines.join("\n"))
}

fn handle_task_create(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let subject = input.get("subject").and_then(|v| v.as_str()).unwrap_or("").trim();
    if subject.is_empty() {
        return ToolOutcome::err("TaskCreate requires a non-empty 'subject'.");
    }
    let description = input.get("description").and_then(|v| v.as_str()).unwrap_or("");
    let active_form = input.get("activeForm").and_then(|v| v.as_str()).unwrap_or(subject);
    let id = format!("T{}", ctx.state.next_task_id.fetch_add(1, Ordering::SeqCst));
    let task = json!({
        "id": id,
        "subject": subject,
        "description": description,
        "activeForm": active_form,
        "status": "pending",
        "owner": Value::Null,
        "blocks": [],
        "blockedBy": [],
        "metadata": input.get("metadata").cloned().unwrap_or_else(|| json!({})),
    });
    ctx.state.tasks.lock().unwrap().push(task.clone());
    let _ = persist_state(ctx);
    ToolOutcome::ok(format!(
        "Created task {}: {}",
        id, subject
    ) + "\n" + &serde_json::to_string_pretty(&task).unwrap_or_default())
}

fn handle_tool_search(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let query = input
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let max_results = input
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(5)
        .max(1) as usize;
    if query.is_empty() {
        if let Some(tool) = input.get("tool").and_then(Value::as_str) {
            if crate::mcp::McpManager::is_mcp_tool(tool) && !ctx.runtime.mcp.has_tool(tool) {
                return ToolOutcome::err(ctx.runtime.mcp.why_not(tool));
            }
            // What the person starts with a slash: how an agent does it.
            if let Some(way) = find::way(tool) {
                return ToolOutcome::ok(way);
            }
            return ToolOutcome::err(format!("'{tool}' is not a tool you can use. Search with 'query' to see what there is."));
        }
        return ToolOutcome::err("ToolSearch requires a non-empty 'query' (or 'tool' and 'input' to call a loaded tool).");
    }
    let named = query.strip_prefix("select:").and_then(|names| find::named(ctx, names));
    ToolOutcome::ok(named.unwrap_or_else(|| find::look(ctx, query.trim_start_matches("select:"), max_results)))
}

/// `Known tasks: T1, T2.`, for a not-found error.
fn known_task_ids(tasks: &[Value]) -> String {
    let ids: Vec<&str> = tasks.iter().filter_map(|t| t.get("id").and_then(|v| v.as_str())).collect();
    if ids.is_empty() {
        "There are no tasks; create one with TaskCreate.".to_string()
    } else {
        format!("Known tasks: {}.", ids.join(", "))
    }
}

/// `Background commands: bg_1 (running), bg_2 (exited 0).`, for errors.
pub(crate) fn known_background_ids(state: &AppState) -> String {
    let mut tasks: Vec<(String, String)> = state
        .background
        .lock()
        .unwrap()
        .values()
        .map(|t| (t.id.clone(), t.status.lock().unwrap().clone()))
        .collect();
    tasks.sort_by_key(|(id, _)| id.trim_start_matches("bg_").parse::<u64>().unwrap_or(u64::MAX));
    if tasks.is_empty() {
        "No background commands are known in this session; start one with Bash(run_in_background=true).".to_string()
    } else {
        let list: Vec<String> = tasks.iter().map(|(id, status)| format!("{id} ({status})")).collect();
        format!("Background commands: {}.", list.join(", "))
    }
}

fn handle_task_get(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(id) = input.get("taskId").and_then(|v| v.as_str()) else {
        return ToolOutcome::err("TaskGet requires 'taskId'.");
    };
    let tasks = ctx.state.tasks.lock().unwrap();
    match tasks.iter().find(|t| t.get("id").and_then(|v| v.as_str()) == Some(id)) {
        Some(task) => ToolOutcome::ok(serde_json::to_string_pretty(task).unwrap_or_default()),
        None => ToolOutcome::err(format!("Task '{id}' not found. {}", known_task_ids(&tasks))),
    }
}

fn handle_task_list(ctx: &ToolContext) -> ToolOutcome {
    let tasks = ctx.state.tasks.lock().unwrap().clone();
    if tasks.is_empty() {
        return ToolOutcome::ok("No tasks.");
    }
    let lines: Vec<String> = tasks
        .iter()
        .map(|task| {
            format!(
                "- {} [{}] {}",
                task.get("id").and_then(|v| v.as_str()).unwrap_or("?"),
                task.get("status").and_then(|v| v.as_str()).unwrap_or("pending"),
                task.get("subject").and_then(|v| v.as_str()).unwrap_or("")
            )
        })
        .collect();
    ToolOutcome::ok(lines.join("\n"))
}

fn handle_task_update(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(id) = input.get("taskId").and_then(|v| v.as_str()) else {
        return ToolOutcome::err("TaskUpdate requires 'taskId'.");
    };
    let mut tasks = ctx.state.tasks.lock().unwrap();
    let Some(task) = tasks
        .iter_mut()
        .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(id))
    else {
        return ToolOutcome::err(format!("Task '{id}' not found. {}", known_task_ids(&tasks)));
    };
    let object = task.as_object_mut().unwrap();
    for key in ["subject", "description", "activeForm", "owner", "status"] {
        if let Some(value) = input.get(key) {
            if !value.is_null() {
                if key == "status" {
                    let status = value.as_str().unwrap_or("");
                    if !matches!(status, "pending" | "in_progress" | "completed" | "stopped") {
                        return ToolOutcome::err(format!(
                            "Invalid status '{status}' (use pending, in_progress, completed, stopped)."
                        ));
                    }
                }
                object.insert(key.to_string(), value.clone());
            }
        }
    }
    for (input_key, field) in [("addBlocks", "blocks"), ("addBlockedBy", "blockedBy")] {
        if let Some(additions) = input.get(input_key).and_then(|v| v.as_array()) {
            let arr = object
                .entry(field.to_string())
                .or_insert_with(|| json!([]))
                .as_array_mut();
            if let Some(arr) = arr {
                for addition in additions {
                    if !arr.contains(addition) {
                        arr.push(addition.clone());
                    }
                }
            }
        }
    }
    let updated = task.clone();
    drop(tasks);
    let _ = persist_state(ctx);
    ToolOutcome::ok(format!(
        "Updated task {id}.\n{}",
        serde_json::to_string_pretty(&updated).unwrap_or_default()
    ))
}

pub fn capture_state(ctx: &ToolContext) -> SessionState {
    ctx.state.captured()
}

pub(crate) fn persist_state(ctx: &ToolContext) -> anyhow::Result<()> {
    crate::brain::facts::keep(ctx);
    capture_state(ctx).save(&ctx.session_dir)
}

/// Keep the facts of a GoalUpdate that never ran (`harness::keep_facts`).
pub(crate) fn keep_facts(ctx: &ToolContext, input: &Value) -> usize {
    let kept = {
        let log = ctx.state.observations.lock().unwrap();
        let outside = |path: &Path| !ctx.permissions.within_workspace(path);
        let cache_root = crate::research::cache::cache_root(&ctx.cwd, &ctx.session_dir);
        let pages = |url: &str, quote: &str| crate::research::citations::quote_status(&ctx.session_id, url, quote, &cache_root);
        let grounding = harness::Grounding { log: &log, harness_runs: &[], cwd: &ctx.cwd, outside: &outside, tainted: ctx.state.memory.tainted(), pages: &pages, taken: crate::brain::facts::taken(ctx) };
        harness::keep_facts(&mut ctx.state.mission.lock().unwrap(), input, &grounding)
    };
    if kept > 0 {
        let _ = persist_state(ctx);
    }
    kept
}

/// Apply a GoalUpdate. Before a criterion is marked done, the harness runs
/// its `check` command itself when the permission mode lets it run without
/// asking; the result decides the criterion either way.
/// Whether the words a model quotes stand in what the person wrote.
fn person_wrote(said: &str, quote: &str) -> bool {
    let plain = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let quote = plain(quote);
    quote.chars().count() >= 8 && plain(said).contains(&quote)
}

async fn handle_goal_update(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let mut input = input.clone();
    if let Some(charter) = input.get_mut("charter").and_then(Value::as_object_mut) {
        if charter.contains_key("mode") {
            let asked = charter.get("askedFor").and_then(Value::as_str).is_some_and(|quote| person_wrote(&ctx.state.security.user_text(), quote));
            charter.insert("askedFor".into(), Value::Bool(asked));
        }
        // Only a time the person gave becomes a mission budget. A model
        // cannot know how long work takes, so its guess never limits work.
        if let Some(minutes) = ctx.state.clock.person_minutes() {
            charter.insert("budgetMinutes".into(), json!(minutes));
            charter.insert("budgetSource".into(), json!("person"));
        } else {
            charter.remove("budgetMinutes");
            charter.remove("budget_minutes");
            charter.remove("budgetSource");
        }
    }
    let input = &input;
    // Questions nobody answered that the agent decides here: checked before
    // anything of this update is applied.
    let verdicts = {
        let mission = ctx.state.mission.lock().unwrap();
        crate::mission::decide::read(mission.as_ref(), input, ctx.depth)
    };
    let verdicts = match verdicts {
        Ok(verdicts) => verdicts,
        Err(err) => return ToolOutcome::err(format!("GoalUpdate failed: {err:#}")),
    };
    let sends = match crate::mission::grants::to_send(input) {
        Ok(sends) => sends,
        Err(err) => return ToolOutcome::err(format!("GoalUpdate failed: {err:#}")),
    };
    let wanted = {
        let mission = ctx.state.mission.lock().unwrap();
        harness::checks_to_run(&mission, input)
    };
    let mut runs = Vec::new();
    let mut ran_for = Vec::new();
    for (index, (text, command)) in wanted.iter().enumerate() {
        if crate::security::check_gate(&ctx.permissions, &ctx.state, &ctx.cwd, command, ctx.unattended_mission()).await.is_ok() {
            let id = format!("check:{}:{index}", uuid::Uuid::new_v4().simple());
            runs.push(harness::run_check_command(&ctx.cwd, command, harness::check_timeout_secs(), &id).await);
            ran_for.push(text.clone());
        }
    }
    let result = {
        let log = ctx.state.observations.lock().unwrap();
        let permissions = ctx.permissions.clone();
        let outside = move |path: &Path| !permissions.within_workspace(path);
        let cache_root = crate::research::cache::cache_root(&ctx.cwd, &ctx.session_dir);
        let pages = |url: &str, quote: &str| {
            crate::research::citations::quote_status(&ctx.session_id, url, quote, &cache_root)
        };
        let grounding = harness::Grounding { log: &log, harness_runs: &runs, cwd: &ctx.cwd, outside: &outside, tainted: ctx.state.memory.tainted(), pages: &pages, taken: crate::brain::facts::taken(ctx) };
        let mut mission = ctx.state.mission.lock().unwrap();
        let met = |m: &Option<harness::Mission>| -> Vec<String> { m.iter().flat_map(|m| &m.criteria).filter(|c| c.is_met()).map(|c| c.text.clone()).collect() };
        let met_before = met(&mission);
        let result = harness::apply_goal_update(&mut mission, input, &grounding);
        if ctx.depth == 0 {
            // What settled, for `memory::credit`: the checks Meccha ran, and
            // criteria newly met with observed evidence.
            for run in runs.iter().filter(|r| r.exit_code.is_some()) {
                ctx.state.memory.note_outcome(run.command.as_deref().unwrap_or(""), run.exit_code == Some(0), "");
            }
            for text in met(&mission).iter().filter(|t| !met_before.contains(t)) {
                ctx.state.memory.note_outcome(text, true, "");
            }
        }
        if let Some(mission) = mission.as_mut() {
            if mission.base_commit.is_empty() {
                mission.base_commit = crate::shift::head_commit(&ctx.cwd).unwrap_or_else(|| "none".to_string());
                if ctx.depth == 0 {
                    mission.sealed_checks = harness::load_sealed(&ctx.session_dir).len();
                }
            }
            let mut checked = Vec::new();
            for (run, text) in runs.iter().zip(&ran_for) {
                let id = mission.criteria.iter().find(|c| c.text.eq_ignore_ascii_case(text)).map(|c| c.id.clone()).unwrap_or_default();
                let check = harness::CheckRun::from_observation(format!("{id} {text}").trim(), run, false);
                if check.exit_code.is_some() {
                    crate::mission::beat(mission, if check.passed { crate::trail::Beat::CheckPassed } else { crate::trail::Beat::CheckFailed });
                }
                mission.measured.record_check(check.clone());
                checked.push((id, check));
            }
            // A check failed after the agent said the criterion was done:
            // the attempt closes with a summary (`autonomy::attempts`).
            if result.is_err() && ctx.depth == 0 {
                let ids: Vec<String> = checked.iter().filter(|(_, c)| !c.passed).map(|(id, _)| id.clone()).filter(|id| !id.is_empty()).collect();
                let runs: Vec<harness::CheckRun> = checked.into_iter().map(|(_, c)| c).collect();
                let tokens = mission.ext.tokens_used;
                if crate::autonomy::attempts::close(mission, &runs, ids, "", "check", tokens).is_some() {
                    mission.autonomy.retry_pending = true;
                }
            }
        }
        result
    };
    let result = result.map(|mut report| {
        for line in crate::mission::decide::apply(ctx, verdicts) {
            report.push_str(&format!("\n{line}"));
        }
        if input.get("status").and_then(Value::as_str).is_some_and(|s| s.trim().eq_ignore_ascii_case("done")) {
            let guard = ctx.state.mission.lock().unwrap();
            let said: Vec<String> = guard.iter().flat_map(|m| &m.ext.log).filter(|e| e.by == "user" && matches!(e.kind.as_str(), "message" | "steer")).map(|e| format!("- {}", truncate_text(e.text.trim(), 1_500))).collect();
            if !said.is_empty() {
                report.push_str(&format!("\n\nThe person's own words for this work, first to last; a later one counts over an earlier one:\n{}\nName to yourself what shows each thing they asked for. Where nothing does, it is open: do it before you hand over.", said.join("\n")));
            }
        }
        report
    });
    // The agent promoted the request to a mission itself: one line, once.
    let announcement = ctx.state.mission.lock().unwrap().as_mut().and_then(crate::mission::take_announcement);
    if let (Some(line), Some(tx)) = (announcement, &ctx.event_tx) {
        let _ = tx.send(AgentEvent::Notice(line));
        // What will wait, said while the user is there to change it.
        let allowed = ctx.state.mission.lock().unwrap().as_ref().is_some_and(|m| crate::mission::grants::commands_allowed(m, &ctx.session_dir));
        if ctx.depth == 0 && !allowed && !ctx.unattended_mission() && matches!(ctx.permissions.current_mode(), PermissionMode::Default | PermissionMode::AcceptEdits) {
            let _ = tx.send(AgentEvent::Notice("Its commands wait for you while you are away · /mission commands on lets those in this project run".to_string()));
        }
    }
    // A charter that asks for an organization starts one (root only).
    if ctx.depth == 0 {
        let settings = &ctx.runtime.loaded.settings.org;
        let notice = ctx.state.mission.lock().unwrap().as_mut().and_then(|m| crate::org::ensure(m, &ctx.cwd, settings));
        if let (Some(line), Some(tx)) = (notice, &ctx.event_tx) {
            let _ = tx.send(AgentEvent::Notice(line));
        }
    }
    match result {
        Ok(mut report) => {
            for line in crate::brain::facts::keep(ctx) {
                report.push_str(&format!("\n{line}"));
            }
            let mut saved = persist_state(ctx);
            if saved.is_ok() && !sends.is_empty() {
                report.push_str(&format!("\n{}", ask::may_send(ctx, &sends).await));
                saved = persist_state(ctx);
            }
            match saved {
                Ok(()) => ToolOutcome::ok(report),
                Err(err) => ToolOutcome::err(format!("Mission updated in memory but could not be saved: {err:#}")),
            }
        }
        Err(err) => {
            let _ = persist_state(ctx);
            ToolOutcome::err(format!("GoalUpdate failed: {err:#}"))
        }
    }
}

fn handle_task_stop(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let id = input
        .get("task_id")
        .or_else(|| input.get("taskId"))
        .or_else(|| input.get("shell_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if id.is_empty() {
        return ToolOutcome::err("TaskStop requires 'task_id'.");
    }
    if let Some(text) = registry::stop_task(id) {
        return ToolOutcome::ok(text);
    }
    if let Some(description) = ctx.state.background_agents.stop(id) {
        agent::announce_stopped_subagent(ctx, id, &description);
        return ToolOutcome::ok(format!("Stopped background agent {id} ({description})."));
    }
    let background = ctx.state.background.lock().unwrap().get(id).cloned();
    if let Some(task) = background {
        if let Some(child) = task.child.lock().unwrap().as_mut() {
            // The whole group: whatever the command started stops too.
            if let Some(pid) = child.id() {
                crate::tools::shell::stop_group(pid as i32);
            }
            let _ = child.start_kill();
        } else {
            // A job reattached after a restart: stop it by its record.
            crate::daemon::jobs::stop(&ctx.session_dir, id);
        }
        *task.status.lock().unwrap() = "stopped".to_string();
        return ToolOutcome::ok(format!("Stopped background task {id}."));
    }
    // Also allow stopping a managed task item.
    let mut tasks = ctx.state.tasks.lock().unwrap();
    if let Some(task) = tasks
        .iter_mut()
        .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(id))
    {
        if let Some(object) = task.as_object_mut() {
            object.insert("status".to_string(), json!("stopped"));
        }
        drop(tasks);
        let _ = persist_state(ctx);
        return ToolOutcome::ok(format!("Marked task {id} as stopped."));
    }
    ToolOutcome::err(format!(
        "No running task or background process with id '{id}'. {}",
        known_background_ids(&ctx.state)
    ))
}

/// Most of a background log returned by one BashOutput call.
const BASH_OUTPUT_MAX_BYTES: u64 = 30_000;

/// Read `[from, to)` of a file, at most the last `cap` bytes of it, without
/// loading the rest (logs of week-long jobs can be gigabytes).
fn read_log_range(path: &std::path::Path, from: u64, to: u64, cap: u64) -> (String, u64) {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let start = from.max(to.saturating_sub(cap));
    let skipped = start - from;
    let Ok(mut file) = std::fs::File::open(path) else {
        return (String::new(), 0);
    };
    if file.seek(SeekFrom::Start(start)).is_err() {
        return (String::new(), 0);
    }
    let mut buf = Vec::new();
    let _ = file.take(to - start).read_to_end(&mut buf);
    (String::from_utf8_lossy(&buf).into_owned(), skipped)
}

pub(crate) fn human_bytes(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

async fn handle_bash_output(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let id = input
        .get("task_id")
        .or_else(|| input.get("taskId"))
        .or_else(|| input.get("bash_id"))
        .or_else(|| input.get("shell_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if id.is_empty() {
        return ToolOutcome::err(format!(
            "BashOutput requires 'task_id': the id Bash returned when it started a command with run_in_background=true. {}",
            known_background_ids(&ctx.state)
        ));
    }
    let task = ctx.state.background.lock().unwrap().get(id).cloned();
    let Some(task) = task else {
        return ToolOutcome::err(format!("No background task with id '{id}'. {}", known_background_ids(&ctx.state)));
    };
    let wait_secs = match input.get("wait") {
        // Until there is something. A command that never says a word (a
        // server) does not hold the talk for ever: the answer is then that
        // it still runs.
        Some(Value::Bool(true)) => 600,
        length => length.and_then(Value::as_u64).unwrap_or(0).min(LONGEST_WAIT),
    };
    let size = |path: &std::path::Path| std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let offset = task.read_offset.load(Ordering::SeqCst);
    if task.status.lock().unwrap().as_str() == "running" && size(&task.output_path) <= offset {
        if let Some(word) = behind::sits_again(&task.going, std::time::Duration::from_secs(wait_secs)) {
            return ToolOutcome::ok(format!("Task {id} [running]\nCommand: {}\n\n{word}", task.command));
        }
    }
    let sat = std::time::Instant::now();
    let watched = behind::Watched::begin(&task.going);
    // Wait (cheaply, without the model polling) for new output or the end.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait_secs);
    let lull = ctx.state.clock.lull();
    let (mut seen, mut spoke) = (offset, None::<std::time::Instant>);
    while std::time::Instant::now() < deadline
        // The end of what was only waited for is wanted, not its next line.
        // Of the others, all they say in one go.
        && (task.going.moved.load(Ordering::SeqCst) || spoke.is_none_or(|at| at.elapsed() < lull))
        && task.status.lock().unwrap().as_str() == "running"
        // What the person or a colleague says goes before what is waited for.
        && !agent::person_waits(ctx)
        && !agent::others_wait(ctx)
        && !registry::urgent(&ctx.session_id)
    {
        registry::stir(std::time::Duration::from_millis(50)).await;
        let now = size(&task.output_path);
        if now > seen {
            (seen, spoke) = (now, Some(std::time::Instant::now()));
        }
    }
    let status = watched.end(&task);
    // Ended before it was asked for: what would be told of it is in here.
    if status != "running" && task.going.moved.load(Ordering::SeqCst) {
        registry::drop_notices(&ctx.state.hears(&ctx.session_id), &format!("<background-task id=\"{id}\""));
    }
    let total = size(&task.output_path);
    let (new_text, skipped) = read_log_range(&task.output_path, offset.min(total), total, BASH_OUTPUT_MAX_BYTES);
    task.read_offset.store(total, Ordering::SeqCst);
    if total > offset {
        task.going.waited.store(0, Ordering::SeqCst);
    } else {
        task.going.waited.fetch_add(sat.elapsed().as_millis() as u64, Ordering::SeqCst);
    }
    let elapsed = chrono::DateTime::parse_from_rfc3339(&task.started_at)
        .map(|start| (chrono::Utc::now() - start.with_timezone(&chrono::Utc)).num_seconds().max(0) as u64)
        .unwrap_or(0);
    let elapsed_time = std::time::Duration::from_secs(elapsed);
    let elapsed = if elapsed >= 3600 {
        format!("{}h {:02}m", elapsed / 3600, elapsed % 3600 / 60)
    } else {
        format!("{}m {:02}s", elapsed / 60, elapsed % 60)
    };
    let body = if new_text.trim().is_empty() {
        "(no new output since the last check)".to_string()
    } else if skipped > 0 {
        format!(
            "[… {} of new output skipped; showing the last {}. The whole log is {}: Grep it, Read it with offset/limit, or `tail -n 200` it …]\n{new_text}",
            human_bytes(skipped),
            human_bytes(total - offset.min(total) - skipped),
            meccha_sys::path::shown(&task.output_path)
        )
    } else {
        new_text
    };
    let hint = if status == "running" {
        let since = std::time::SystemTime::now() - elapsed_time;
        let known = behind::outlook(ctx, &task.going, &ctx.cwd, since, None);
        format!("\n\nStill running. {known}Go on with whatever does not need it. If your answer stands without it, stop it and answer. Only when nothing else is left, wait for it (wait: 600, in seconds): that returns at its {}end.", if task.going.moved.load(Ordering::SeqCst) { "" } else { "next halt or its " })
    } else {
        String::new()
    };
    ToolOutcome::ok(format!(
        "Task {id} [{status} · {elapsed} elapsed · {} output]\nCommand: {}\nOutput file: {}\n\nNew output:\n{body}{hint}",
        human_bytes(total),
        task.command,
        meccha_sys::path::shown(&task.output_path)
    ))
}

async fn handle_skill(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(name) = input.get("skill").and_then(|v| v.as_str()) else {
        return ToolOutcome::err("Skill requires 'skill'.");
    };
    let name = name.trim().trim_start_matches('/');
    let args = input.get("args").and_then(|v| v.as_str()).unwrap_or("");
    let now = ctx.runtime.now();
    let hit = crate::skill_names::find(&ctx.runtime, name);
    if !matches!(&hit, Hit::Skill(s) if s.name == name) {
        // A plugin's own name shows what it brings; its commands open as skills do.
        if let Some(command) = now.commands.get(name).filter(|c| c.plugin.is_some()) {
            return ToolOutcome::ok(crate::skill_text::command(ctx, command, args).await);
        }
        if let Some(plugin) = now.plugins.iter().rev().find(|p| p.name == name && p.pack.root.is_dir()) {
            let mut text = crate::context::plugin_contents(&now, plugin);
            text.extend(crate::plugins::lacks(&ctx.config_dir, &plugin.pack).await.into_iter().map(|l| format!("\n{l}")));
            return ToolOutcome::ok(text);
        }
    }
    let skill = match hit {
        Hit::Skill(skill) => skill,
        Hit::Several(names) => return ToolOutcome::err(format!("'{name}' fits several skills: {}. Open the one you mean by that name.", names.join(", "))),
        Hit::None => return ToolOutcome::err(crate::skill_names::unknown(&ctx.runtime, name)),
    };
    let mut out = crate::skill_text::skill(ctx, &skill, args).await;
    if let Some(caution) = crate::skill_record::caution(ctx, &skill) {
        out.insert_str(0, &caution);
        // What is written after it may say what the web said.
        ctx.state.memory.taint();
    }
    crate::abilities::opened(&ctx.runtime, &skill);
    // The skill a plugin is named after stands for all of it.
    let others: Vec<String> = crate::skill_names::of(&ctx.runtime, &skill.name).into_iter().map(|s| s.name).filter(|n| *n != skill.name).collect();
    if !others.is_empty() {
        out.push_str(&format!("\nThis plugin also has the skills {}.", others.join(", ")));
    }
    ToolOutcome::ok(out)
}

/// Built-in tool schemas. Descriptions are intentionally explicit because they
/// are the model's only contract for arguments.
pub fn builtin_tool_defs() -> Vec<ToolDef> {
    builtin_tools().to_vec()
}

/// The same, built once and borrowed. Every request and every tool call
/// looks here, and building the schemas costs far more than reading them.
pub fn builtin_tools() -> &'static [ToolDef] {
    static DEFS: std::sync::OnceLock<Vec<ToolDef>> = std::sync::OnceLock::new();
    DEFS.get_or_init(build_tool_defs)
}

fn build_tool_defs() -> Vec<ToolDef> {
    let mut defs = core_tool_defs();
    defs.extend(crate::memory::tool::tool_defs());
    defs.push(crate::fieldnotes::tool_def());
    // The native browser: one tool over the whole contract.
    defs.push(browser::tool_def());
    // Offered only to unattended runs (see `Agent::tool_definitions`).
    defs.push(crate::daemon::wake::tool_def());
    // Offered only while an organization runs (see `Agent::tool_definitions`).
    defs.push(crate::org::tool_def());
    // Offered only to an agent with someone to talk to (a mission or an
    // organization; see `Agent::tool_definitions`).
    defs.push(crate::talk::tool::tool_def());
    // Offered only when a different consult model is configured.
    defs.push(crate::org::consult::tool_def());
    // Native tools outside the core set, deferred by default (see `registry`).
    defs.extend(registry::ext_defs());
    defs
}

fn core_tool_defs() -> Vec<ToolDef> {
    vec![
        ToolDef::new(
            "Read",
            &format!("Read a file. Text comes back as lines with 1-based line numbers; use offset and limit for large files. Read a file before editing it. Images (PNG, JPEG, GIF, WebP) are shown to you, so you can look at a render, plot or screenshot you made. Video and sound are opened as timed frames, measured movement, loudness and pitch, so you can check what moves or sounds. 3D files (GLB, glTF, OBJ, STL, PLY) are drawn from all sides and measured: size, parts, holes, what floats or crosses; part or from looks closer.{} Files of any size are read in parts. Secret values in .env files come as stand-ins, which you can use in commands as they are.", readers::DESCRIPTION_NOTE),
            {
                let mut schema = json!({
                    "type": "object",
                    "properties": {
                        "file_path": {"type": "string", "description": "Absolute or cwd-relative file path. ~ is expanded."},
                        "offset": {"type": "integer", "description": "1-based first line to return."},
                        "limit": {"type": "integer", "description": "Maximum number of lines to return (default 2000)."}
                    },
                    "required": ["file_path"]
                });
                if let (Some(props), Value::Object(extra)) = (schema["properties"].as_object_mut(), readers::schema_properties()) {
                    props.extend(extra);
                }
                schema
            },
        ),
        ToolDef::new(
            "Write",
            "Create or overwrite a file. For an existing file, Read it first. Parent directories are created. A backup is saved for /undo.",
            json!({
                "type": "object",
                "properties": {
                    "file_path": {"type": "string", "description": "File path to write."},
                    "content": {"type": "string", "description": "Full file content."}
                },
                "required": ["file_path", "content"]
            }),
        ),
        ToolDef::new(
            "Edit",
            "Exact string replacement in a file. old_string must match the file's current text exactly (look at the file first with Read or any other tool). If more than one match exists, set replace_all=true or include more context. A backup is saved for /undo.",
            json!({
                "type": "object",
                "properties": {
                    "file_path": {"type": "string"},
                    "old_string": {"type": "string", "description": "Exact text to replace."},
                    "new_string": {"type": "string", "description": "Replacement text."},
                    "replace_all": {"type": "boolean", "description": "Replace every occurrence (default false)."}
                },
                "required": ["file_path", "old_string", "new_string"]
            }),
        ),
        ToolDef::new(
            "MultiEdit",
            "Apply several exact string replacements to one file in order in a single call. Read the file first. Each edit has old_string, new_string, and optional replace_all=true. Edits apply sequentially; if any edit fails, no changes are written. Uses one checkpoint for /undo and returns a unified diff.",
            json!({
                "type": "object",
                "properties": {
                    "file_path": {"type": "string", "description": "File to edit."},
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "old_string": {"type": "string", "description": "Exact text to replace. Include enough context to be unique."},
                                "new_string": {"type": "string", "description": "Replacement text."},
                                "replace_all": {"type": "boolean", "description": "Replace every occurrence (default false)."}
                            },
                            "required": ["old_string", "new_string"]
                        }
                    }
                },
                "required": ["file_path", "edits"]
            }),
        ),
        ToolDef::new(
            "NotebookEdit",
            "Edit a Jupyter .ipynb notebook cell: replace, insert, or delete. Use cell_id from the notebook or cell_number (0-based).",
            json!({
                "type": "object",
                "properties": {
                    "notebook_path": {"type": "string"},
                    "cell_id": {"type": "string"},
                    "cell_number": {"type": "integer", "minimum": 0},
                    "new_source": {"type": "string"},
                    "cell_type": {"type": "string", "enum": ["code", "markdown", "raw"]},
                    "edit_mode": {"type": "string", "enum": ["replace", "insert", "delete"], "default": "replace"}
                },
                "required": ["notebook_path"]
            }),
        ),
        ToolDef::new(
            "Bash",
            &format!("{} Returns stdout, stderr, and exit code. Use for builds, tests, git, and other terminal work. A command that takes long goes on in the background by itself and you are told when it ends; meanwhile work on, or wait with BashOutput. For what never ends (servers) or is known to be long set run_in_background=true. TaskStop stops either.", meccha_sys::shell::tool_text()),
            json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "Shell command to execute."},
                    "timeout": {"type": "integer", "minimum": 1000, "maximum": 3600000, "description": "How long to wait for it, in milliseconds; then it goes on in the background."},
                    "description": {"type": "string", "description": "Short human-readable description of what the command does."},
                    "run_in_background": {"type": "boolean", "description": "Run it in the background and return a task id."},
                    "keep": {"type": "boolean", "description": "Outlives Meccha. Background only, for what the person goes on using."}
                },
                "required": ["command"]
            }),
        ),
        ToolDef::new(
            "Glob",
            "Find files by glob pattern. Supports **, *, ?, and {a,b}. Respects .gitignore and skips dependency/build folders. Returns paths sorted lexicographically, up to 500 per call; use offset for the next page.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Glob pattern such as src/**/*.rs or *.json."},
                    "path": {"type": "string", "description": "Directory to search (default: working directory)."},
                    "offset": {"type": "integer", "minimum": 0, "description": "Skip this many matching paths (default 0)."}
                },
                "required": ["pattern"]
            }),
        ),
        ToolDef::new(
            "Grep",
            "Search files with a Rust regular expression. output_mode: files_with_matches (default), content, or count. Filter with glob or type (rust, ts, js, py, go, java, c, cpp, json, md, yaml, toml, html, css, sh, sql, php, ruby).",
            json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Regular expression to search for."},
                    "path": {"type": "string", "description": "File or directory to search (default: working directory)."},
                    "glob": {"type": "string", "description": "Glob filter such as *.rs or src/**/*.ts; a leading ! excludes instead (!*_test.go)."},
                    "type": {"type": "string", "description": "File type shortcut."},
                    "output_mode": {"type": "string", "enum": ["files_with_matches", "content", "count"], "default": "files_with_matches"},
                    "-i": {"type": "boolean", "description": "Case-insensitive search."},
                    "-n": {"type": "boolean", "description": "Show line numbers in content mode (default true)."},
                    "multiline": {"type": "boolean", "description": "Allow patterns to match across line boundaries."},
                    "head_limit": {"type": "integer", "minimum": 1, "description": "Maximum result entries (default 200)."},
                    "offset": {"type": "integer", "minimum": 0, "description": "Skip this many result entries (default 0)."}
                },
                "required": ["pattern"]
            }),
        ),
        ToolDef::new(
            "WebFetch",
            "Fetch a public HTTP(S) URL and return its main content as Markdown (navigation and page chrome removed; PDFs as text). Small pages come back whole. Large pages return an outline plus the sections that best match prompt, with char offsets: pass offset (and limit) to read any part. Pages are cached, so re-reading is cheap. GitHub file pages are read raw. Prefer it to curl or wget for reading pages. With quote, nothing is fetched: it checks that the URL was fetched in this session and the quoted text appears on the cached page (use it before citing). The address of a picture shows it and saves it.",
            json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "HTTP or HTTPS URL."},
                    "prompt": {"type": "string", "description": "What to look for; on large pages it selects the most relevant sections."},
                    "offset": {"type": "integer", "minimum": 0, "description": "Char position to read from (from the outline, a section range, or a previous footer)."},
                    "limit": {"type": "integer", "minimum": 200, "description": "Chars to read from offset (default 12000, max 40000)."},
                    "raw": {"type": "boolean", "description": "Whole page text without main-content extraction."},
                    "pictures": {"type": "boolean", "description": "Also collect the page's pictures: one numbered sheet to look at, each saved at full quality."},
                    "refresh": {"type": "boolean", "description": "Revalidate the cached copy with the server now."},
                    "quote": {"type": "string", "description": "Verify a citation instead of fetching: the exact text you quote from this URL."}
                },
                "required": ["url"]
            }),
        ),
        ToolDef::new(
            "WebSearch",
            "Search the whole web: ordinary search pages in a browser of its own, search services and open archives; the first usable list, with title, URL, snippet and date. A site named in allowed_domains is searched itself. Package questions also get the registry's facts (latest version, docs, repo, the version this project locks). Use short, broad queries first, then narrow, in the words a page on the subject would use. Follow up with WebFetch to read a result. Use allowed_domains or blocked_domains to scope results (not both). With pictures, you also see what the pages show: when how something looks matters, look.",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Search query."},
                    "pictures": {"type": "boolean", "description": "Also collect the pictures on the pages found: one numbered sheet to look at, each saved at full quality."},
                    "allowed_domains": {"type": "array", "items": {"type": "string"}},
                    "blocked_domains": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["query"]
            }),
        ),
        ToolDef::new(
            "Agent",
            "Start an agent that works beside you: on a part, or, where no check you can run would show a wrong answer, on the same question from another side. It gets a fresh context, uses only its own tools, and returns a distilled final report. Independent Agent calls in one message run in parallel. Start as many as are useful, hundreds or thousands at once; those over the measured limit (stated below) queue by themselves. While you wait for your own, your working slot is lent to them. With run_in_background=true you keep working and the report arrives later as an <agent-report> message (AgentWait blocks for it, TaskStop cancels it). Your turn does not end while your background agents still run. Types: general-purpose, Explore, Plan, security-auditor, researcher, code-reviewer, test-runner, ux-reviewer, file-picker, or any custom agent name. Use output_schema to request a validated JSON result, skills to preload named skills, and resume with a returned agent id to continue the same subagent later with its prior context. The prompt must be self-contained: the goal, the person's own words about this part, their limits and none you made up, relevant paths, and what to return.",
            json!({
                "type": "object",
                "properties": {
                    "description": {"type": "string", "description": "Short 3-6 word description of the delegated task."},
                    "prompt": {"type": "string", "description": "Complete task for the subagent (or the next instruction when resuming)."},
                    "subagent_type": {"type": "string", "description": "Agent type name (default general-purpose)."},
                    "model": {"type": "string", "description": "Optional model override; 'small' uses the configured small/fast model."},
                    "output_schema": {"type": "object", "description": "Optional JSON Schema. The subagent's final answer must be valid JSON matching it, retried up to 2 times on mismatch."},
                    "skills": {"type": "array", "items": {"type": "string"}, "description": "Optional skill names to preload into this subagent's context for this run."},
                    "max_turns": {"type": "integer", "minimum": 1, "description": "Optional cap on its model calls. Omitted, it works until the task is done."},
                    "resume": {"type": "string", "description": "Agent id from a prior Agent result to continue with its saved conversation context."},
                    "run_in_background": {"type": "boolean", "description": "Return its agent id at once; the report comes later."},
                    "isolation": {"type": "string", "enum": ["none", "worktree"], "description": "worktree: its own copy of the workspace (git, uncommitted changes included); its edits stay out of yours until you merge them with the Worktree tool. For risky changes or parallel writers."}
                },
                "required": ["description", "subagent_type"]
            }),
        ),
        ToolDef::new(
            "AgentWait",
            "Wait for background subagents (started with Agent run_in_background=true) and return their reports. With no ids it returns with the next that is done (of a large swarm, with an eighth), so that you go on with it while the others work; with ids it waits for all of those. Reports returned here are not delivered again.",
            json!({
                "type": "object",
                "properties": {
                    "ids": {"type": "array", "items": {"type": "string"}, "description": "Wait for all of these (default: the next report)."},
                    "timeout_s": {"type": "integer", "minimum": 1, "description": "Optional: return after this many seconds even if some are still running."}
                }
            }),
        ),
        tell::tool_def(),
        ToolDef::new(
            "TodoWrite",
            "Replace the session todo list. Keep exactly one item in_progress when working. Meccha looks up each item's search before the step begins.",
            json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": {"type": "string"},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]},
                                "activeForm": {"type": "string"},
                                "search": {"type": "string", "description": "Search words: how the best do this, what goes wrong; \"\" if it makes nothing"}
                            },
                            "required": ["content", "status", "activeForm", "search"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        ),
        ToolDef::new(
            "TaskCreate",
            "Create a managed task in the session task list. Use for multi-step work that benefits from dependencies and status tracking.",
            json!({
                "type": "object",
                "properties": {
                    "subject": {"type": "string", "description": "Short imperative task title."},
                    "description": {"type": "string", "description": "Detailed task description."},
                    "activeForm": {"type": "string", "description": "Present-continuous label shown while active."},
                    "metadata": {"type": "object"}
                },
                "required": ["subject", "description"]
            }),
        ),
        ToolDef::new(
            "TaskGet",
            "Get one managed task by id.",
            json!({"type": "object", "properties": {"taskId": {"type": "string"}}, "required": ["taskId"]}),
        ),
        ToolDef::new(
            "TaskList",
            "List all managed tasks with status and dependencies.",
            json!({"type": "object", "properties": {}}),
        ),
        ToolDef::new(
            "TaskUpdate",
            "Update a managed task: status, subject, description, owner, activeForm, addBlocks, addBlockedBy. Set status to completed when done.",
            json!({
                "type": "object",
                "properties": {
                    "taskId": {"type": "string"},
                    "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "stopped"]},
                    "subject": {"type": "string"},
                    "description": {"type": "string"},
                    "owner": {"type": "string"},
                    "activeForm": {"type": "string"},
                    "addBlocks": {"type": "array", "items": {"type": "string"}},
                    "addBlockedBy": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["taskId"]
            }),
        ),
        ToolDef::new(
            "GoalUpdate",
            "Create or update the persistent long-horizon mission ledger. Use for open-ended, long, or multi-step missions. Record the goal, acceptance criteria with evidence, verified facts, artifacts, and blockers; the steps to get there stay in TodoWrite, which is saved with it. State survives compaction, resume, and restarts; Meccha uses it to continue autonomously and to audit completion. Start a mission with `goal`; mark a criterion done only with observed evidence in its `proof` (tool call id, command, file, or fetched quote), which Meccha confirms. Set status active, blocked, or done. When you size a request as hours of work or more, promote it to a mission yourself in one call (goal, criteria, charter with non-goals and any time limit the person gave) and keep working without asking; a mission that turns out small just finishes. Never estimate how long work will take or invent a time budget.",
            json!({
                "type": "object",
                "properties": {
                    "goal": {"type": "string", "description": "Set or replace the mission goal. Required when no mission exists. A different goal starts a fresh mission."},
                    "status": {"type": "string", "enum": ["active", "blocked", "done"], "description": "Mission status. done requires every criterion to be done with evidence; blocked requires at least one blocker."},
                    "criteria": {
                        "type": "array",
                        "description": "Replace the acceptance criteria list (send every criterion; ones you leave out are recorded as removed). A criterion is done only with observed evidence in `proof`; a description of what you did is not evidence, and done without proof is refused.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "text": {"type": "string", "description": "Concrete, verifiable criterion."},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "done", "blocked"]},
                                "proof": {
                                    "type": "array",
                                    "description": "Observed evidence, confirmed by Meccha: {\"call\": \"<tool call id>\"}, {\"command\": \"<exact command that exited 0 this session>\"}, {\"file\": \"<path>\"} (its current content), or {\"url\": \"…\", \"quote\": \"<verbatim text from the fetched page>\"}. Required when status is done.",
                                    "items": {"type": "object"}
                                },
                                "check": {"type": "string", "description": "Optional command whose exit 0 shows the criterion holds. Meccha runs it to verify the criterion and again at the audit."},
                                "evidence": {"type": "string", "description": "Optional note on how it was verified (shown beside the proof)."},
                                "derivedFrom": {"type": "array", "items": {"type": "string"}, "description": "Ids of facts this conclusion rests on (F3); if one turns out wrong, this becomes suspect."},
                                "dependsOn": {"type": "array", "items": {"type": "string"}, "description": "Criteria (ids or texts) this one waits on; the open ones whose dependencies are met form the frontier."},
                                "milestone": {"type": "string", "description": "Milestone label (M1). A met milestone whose check later fails is reopened."}
                            },
                            "required": ["text"]
                        }
                    },
                    "facts": {"type": "array", "description": "Append durable findings (deduplicated): a string (recorded as inferred), or {\"text\": \"…\", \"proof\": [...], \"derivedFrom\": [\"F1\"]} (observed when the proof is confirmed)."},
                    "retract": {"type": "array", "items": {"type": "object"}, "description": "Mark facts wrong: [{\"id\": \"F3\", \"reason\": \"…\", \"proof\": [...]}]. Needs observed evidence; facts derived from it become suspect."},
                    "artifacts": {"type": "array", "items": {"type": "string"}, "description": "Append created or modified files/artifacts (deduplicated)."},
                    "blockers": {"type": "array", "items": {"type": "string"}, "description": "Replace known blockers or missing user inputs."},
                    "charter": {
                        "type": "object",
                        "description": "Scope and effort, versioned: set when you promote a request to a mission, change only when the scope really changes.",
                        "properties": {
                            "nonGoals": {"type": "array", "items": {"type": "string"}, "description": "Results nobody asked for that this mission leaves out. Never a way of making it: that stays open."},
                            "budgetMinutes": {"type": "integer", "description": "Only when the person gave a time limit in their request: the minutes they gave, less time already gone. Never estimate or invent a wall-clock budget; Meccha reads it from their words."},
                            "budgetTokens": {"type": "integer"},
                            "stopRule": {"type": "string", "description": "For open-ended goals: when to stop (e.g. no gain in 3 tries)."},
                            "mode": {"type": "string", "enum": ["organized", "discovery"], "description": "Only when the person asked for an organization of many agents (discovery: one for open-ended research). However big the work is, never your own choice."},
                            "askedFor": {"type": "string", "description": "With mode: the words they asked for it with, copied exactly."},
                            "oracles": {"type": "array", "items": {"type": "string"}, "description": "Check commands gating merges."},
                            "metric": {"type": "string", "description": "Command printing the score."},
                            "metricGoal": {"type": "string", "enum": ["max", "min"]}
                        }
                    },
                    "sends": {
                        "type": "array",
                        "description": "Only when the goal needs something sent or published on a site, in a program, by a command or a server's tool: name it at the start of the mission. The person is asked once, and their yes lets you send there, to them, until the mission ends.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "place": {"type": "string", "description": "The site (mail.example.com), the program (Mail), the command (mail) or the MCP server (its name)."},
                                "recipient": {"type": "string", "description": "Who gets it, as it will stand there, with commas between several; for a web hook the path of its address (/services/T1/B2). Leave out for a post to everybody."},
                                "what": {"type": "string", "description": "What goes out, in a few words."}
                            },
                            "required": ["place"]
                        }
                    },
                    "lines": {"type": "array", "items": {"type": "object"}, "description": "Lines of work, upserted by name: {\"name\", \"prediction\", \"budget\", \"kill\": \"<when to drop it>\", \"status\": \"active|killed|done\", \"reason\"}. Killing one needs the reason."},
                    "best": {"type": "string", "description": "The best result so far (open-ended goals): what it is and where, with its measured value."},
                    "decide": {
                        "type": "array",
                        "description": "Settle questions the user did not answer in time, once you are told so. Each: which question, your answer, why, and how it is undone; or leave: true when only the user may decide it (money, sending, deleting for good, permissions).",
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": {"type": "string", "description": "Its id (Q1)."},
                                "answer": {"type": "string", "description": "One of its options, or your own."},
                                "why": {"type": "string"},
                                "undo": {"type": "string", "description": "How it is undone if the user wants it otherwise."},
                                "leave": {"type": "boolean"}
                            },
                            "required": ["question"]
                        }
                    },
                    "replanReason": {"type": "string", "description": "Why the criteria's dependencies changed (recorded in the decision log)."},
                    "oracles": {"type": "array", "items": {"type": "object"}, "description": "Known-good oracles, named once at charter time ([] if none): {\"kind\": \"differential\" (the pre-mission code vs now on the same command) | \"reference\" (an external tool, exit 0 passes) | \"golden\" (output must match a file), \"command\", \"golden\": \"<file>\"}. Meccha validates each by running it."},
                    "attempt": {"type": "object", "description": "Your current attempt, for its summary if a check later fails: {\"hypothesis\", \"approach\", \"untried\": [...]}."}
                }
            }),
        ),
        ToolDef::new(
            "TaskStop",
            "Stop a running background process or background subagent, or mark a managed task stopped. Accepts task_id (the id returned by a background Bash command or a background Agent call).",
            json!({
                "type": "object",
                "properties": {"task_id": {"type": "string"}},
                "required": ["task_id"]
            }),
        ),
        ToolDef::new(
            "BashOutput",
            "Check a background Bash command started with run_in_background=true: its status (running / exited N), elapsed time, and the output produced since the last check (the last 30 KB of it at most; the full log is in the output file). While it runs, go on with whatever does not need it; when nothing else is left, set wait: it blocks up to that many seconds, until the command ends or falls silent after new output.",
            json!({
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "Task id returned by a background Bash call."},
                    "wait": {"type": "integer", "minimum": 0, "description": "Seconds to wait for its end, or for a halt after new output, before returning (default 0)."}
                },
                "required": ["task_id"]
            }),
        ),
        ToolDef::new(
            "Skill",
            "Load a skill's full instructions by name. Use when a part of the work matches an available skill. The result includes the skill base directory; resolve scripts/ and references/ relative to it.",
            json!({
                "type": "object",
                "properties": {
                    "skill": {"type": "string", "description": "Skill name."},
                    "args": {"type": "string", "description": "Optional arguments or context for the skill."}
                },
                "required": ["skill"]
            }),
        ),
        ToolDef::new(
            "AskUserQuestion",
            "Ask the user one to four multiple-choice questions when requirements are ambiguous and cannot be resolved by investigation (explore first). One decision per question: split compound questions. Give each its impact, and as default the option you lean to; benign ones are never asked, only logged. It waits a few minutes; if nobody answers you are told what independent advisers say, and you decide what can be undone (what cannot stays with the user). During a mission it returns at once and you are told at the deadline; keep working on what it does not block.",
            json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": {"type": "string"},
                                "header": {"type": "string", "description": "Short label, max 12 chars."},
                                "multiSelect": {"type": "boolean"},
                                "options": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": {"type": "string"},
                                            "description": {"type": "string"},
                                            "reversible": {"type": "boolean", "description": "Is choosing this easy to undo?"}
                                        },
                                        "required": ["label", "description"]
                                    }
                                },
                                "default": {"type": "string", "description": "Label of the option you lean to. It never takes effect by itself: if no one answers, you decide."},
                                "impact": {"type": "string", "enum": ["critical", "divergent", "benign"], "description": "critical: the task fails without the right answer; divergent: outcomes differ by answer; benign: you can infer it (logged as an assumption, never asked)."},
                                "reversible": {"type": "boolean", "description": "Can a wrong answer be undone later? (default true). Say false for money, sending or publishing, deleting for good and permissions: those wait for the user."},
                                "blocks": {"type": "array", "items": {"type": "string"}, "description": "Criterion ids (C2) that cannot progress until it is answered."},
                                "blast_radius": {"type": "string", "description": "What a wrong answer would touch, in a word: file, module, project, data or users."}
                            },
                            "required": ["question", "header", "options"]
                        }
                    }
                },
                "required": ["questions"]
            }),
        ),
        ToolDef::new(
            "EnterPlanMode",
            "Enter planning mode: explore and design before editing. File edits and mutating shell commands are blocked until ExitPlanMode is approved.",
            json!({"type": "object", "properties": {}}),
        ),
        ToolDef::new(
            "ExitPlanMode",
            "Request approval for the plan and leave plan mode. Requires user approval unless permissions are bypassed. Only call after the plan is complete.",
            json!({
                "type": "object",
                "properties": {"plan": {"type": "string", "description": "Optional concise plan summary."}}
            }),
        ),
        ToolDef::new(
            "ToolSearch",
            "Find what is not in your list: more tools, and all else Meccha can do. Tools: of MCP servers, and those below. The rest: a schedule, work with the window closed, undo, sessions, settings, how it works. Say in plain words what you want to do; `select:Name1,Name2` gives exact names. The best match comes whole. Call a tool that is not in your list by passing `tool` and `input` here.",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "What you want to do, or select:Name1,Name2."},
                    "max_results": {"type": "integer", "minimum": 1, "description": "Default 5."},
                    "tool": {"type": "string", "description": "Call this loaded tool."},
                    "input": {"type": "object", "description": "Its input."}
                }
            }),
        ),
        ToolDef::new(
            "ListMcpResourcesTool",
            "List resources exposed by connected MCP servers. Optionally filter by server name.",
            json!({"type": "object", "properties": {"server": {"type": "string"}}}),
        ),
        ToolDef::new(
            "ReadMcpResourceTool",
            "Read one MCP resource by server name and URI.",
            json!({"type": "object", "properties": {"server": {"type": "string"}, "uri": {"type": "string"}}, "required": ["server", "uri"]}),
        ),
    ]
}

/// Resolve a path for tests and callers.
pub fn resolve(ctx: &ToolContext, raw: &str) -> PathBuf {
    resolve_user_path(raw, &ctx.cwd)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::{AppConfigFile, PermissionMode, ProviderConfig, ProviderOverrides};
    use crate::context::{LoadOptions, LoadedContext, SettingSources};
    use crate::hooks::HookEngine;
    use crate::mcp::McpManager;
    use crate::provider::ProviderClient;
    use crate::ui::DenyPrompter;
    use std::collections::BTreeMap;

    fn record(id: &str) -> SubagentRecord {
        SubagentRecord {
            id: id.into(),
            agent_type: "general-purpose".into(),
            description: "d".into(),
            model: "m".into(),
            parent_id: "p".into(),
            status: "running".into(),
            started_at: chrono::Utc::now().to_rfc3339(),
            duration_ms: 0,
            turns: 0,
            tool_calls: 0,
            thinking: String::new(),
            report: String::new(),
            entries: Vec::new(),
            prompt: String::new(),
            session_dir: String::new(),
            called: String::new(),
        }
    }

    #[test]
    fn a_resumed_session_can_still_undo_and_backups_never_collide() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        open_checkpoints(&ctx.state, &ctx.session_dir);
        let (a, b, new) = (dir.path().join("a.txt"), dir.path().join("b.txt"), dir.path().join("new.txt"));
        fs::write(&a, "a1").unwrap();
        fs::write(&b, "b1").unwrap();
        for path in [&a, &b, &new] {
            checkpoint_file(&ctx, path).unwrap();
        }
        fs::write(&a, "a2").unwrap();
        fs::write(&b, "b2").unwrap();
        fs::write(&new, "x").unwrap();
        for path in [&a, &b, &new] {
            ctx.state.mark_edited(path);
        }
        // Another process resumes the session and edits again.
        let again = ToolContext { state: Arc::new(AppState::default()), ..ctx.clone() };
        open_checkpoints(&again.state, &again.session_dir);
        assert_eq!(again.state.checkpoints.lock().unwrap().len(), 3);
        checkpoint_file(&again, &a).unwrap();
        fs::write(&a, "a3").unwrap();
        again.state.mark_edited(&a);
        rewind_checkpoints(&again, 2).unwrap();
        assert_eq!((fs::read_to_string(&a).unwrap().as_str(), new.exists()), ("a2", false));
        // What was undone stays undone at the next resume.
        open_checkpoints(&again.state, &again.session_dir);
        rewind_checkpoints(&again, 9).unwrap();
        assert_eq!((fs::read_to_string(&a).unwrap(), fs::read_to_string(&b).unwrap()), ("a1".into(), "b1".into()));
        open_checkpoints(&again.state, &again.session_dir);
        assert!(again.state.checkpoints.lock().unwrap().is_empty());
    }

    #[test]
    fn subagent_traces_stay_bounded_in_memory() {
        let state = AppState::default();
        let chunk = "x".repeat(10_000);
        for n in 0..12 {
            let id = format!("a{n}");
            state.start_subagent(record(&id));
            for i in 0..2_000 {
                state.record_subagent_entry(&id, SubagentEntry::new("tool_result", None, chunk.clone(), false));
                state.append_subagent_thinking(&id, &chunk);
                if i % 100 == 0 {
                    state.append_subagent_text(&id, "progress ");
                }
            }
            {
                let guard = state.subagents.lock().unwrap();
                let live = guard.iter().find(|r| r.id == id).unwrap();
                assert!(trace_bytes(live) <= LIVE_TRACE_BYTES + 300_000, "{}", trace_bytes(live));
                assert!(live.entries[0].text.contains(TRIM_MARKER), "{}", live.entries[0].text);
            }
            state.finish_subagent(&id, "completed", "report".into(), 1, 1);
        }
        let guard = state.subagents.lock().unwrap();
        let total: usize = guard.iter().map(trace_bytes).sum();
        assert!(total <= ALL_TRACES_BYTES, "{total}");
        for r in guard.iter() {
            assert!(trace_bytes(r) <= FINISHED_TRACE_BYTES + 300_000);
            assert_eq!(r.report, "report");
            assert!(r.entries.last().map(|e| e.kind == "tool_result" || e.kind == "thinking" || e.kind == "notice").unwrap());
        }
        // The marker counts everything dropped so far.
        let dropped: usize = guard[0].entries[0].text.trim_start_matches('…').split_whitespace().next().unwrap().parse().unwrap();
        assert!(dropped > 3_000, "{dropped}");
    }

    pub(crate) fn test_context(cwd: &std::path::Path) -> ToolContext {
        let runtime = test_runtime(cwd, "http://127.0.0.1:9", 100_000, 5);
        let permissions = runtime.permissions.clone();
        ToolContext {
            cwd: cwd.to_path_buf(),
            config_dir: cwd.join(".meccha-test"),
            session_dir: cwd.join(".meccha-test/session"),
            session_id: "test-session".to_string(),
            runtime,
            permissions,
            state: Arc::new(AppState::default()),
            depth: 0,
            prompter: Arc::new(DenyPrompter),
            interactive: false,
            event_tx: None,
            long_goes_on: false,
            steps: None,
            call: String::new(),
            can: None,
        }
    }

    /// A runtime against `base_url` (e.g. a `mock_server`), with fast retries.
    pub(crate) fn test_runtime(
        cwd: &std::path::Path,
        base_url: &str,
        context_window: usize,
        max_turns: usize,
    ) -> Arc<Runtime> {
        let provider_config = ProviderConfig {
            protocol: crate::config::Protocol::Anthropic,
            base_url: base_url.to_string(),
            model: "test".to_string(),
            auth: Some("none".to_string()),
            // Requests are compared word for word; the marks move on.
            prompt_cache: Some(false),
            ..Default::default()
        };
        let _ = ProviderOverrides::default();
        let mut provider = ProviderClient::new(provider_config.clone()).unwrap();
        provider.retry.base_delay = std::time::Duration::from_millis(5);
        provider.retry.max_delay = std::time::Duration::from_millis(20);
        // The tier follows the window, as at a real session start.
        let resolved = provider.models.resolve("test");
        let tool_profile = crate::tools::registry::ToolSettings::default().resolve("test");
        let (plan, _) = crate::models::session::fit(resolved, context_window, 1.0, "test", &builtin_tool_defs(), &tool_profile);
        let loaded = LoadedContext {
            settings: Default::default(),
            memory: String::new(),
            theirs: String::new(),
            parts: vec![],
            read_at: crate::memory::clear::now(),
            memory_files: vec![],
            skills: BTreeMap::new(),
            commands: BTreeMap::new(),
            agents: BTreeMap::new(),
            plugins: vec![],
            mcp_servers: BTreeMap::new(),
            setting_files: vec![],
            warnings: vec![],
            gone: vec![],
            restricted: vec![],
            found: Default::default(),
        };
        let permissions = Arc::new(PermissionEngine::new(
            cwd.to_path_buf(),
            vec![],
            PermissionMode::BypassPermissions,
            false,
            &Default::default(),
            &[],
            &[],
        ));
        Arc::new(Runtime {
            provider,
            provider_source: "test".to_string(),
            server_version: None,
            model: "test".to_string(),
            small_model: None,
            fallback_model: None,
            max_tokens: 1024,
            context_window,
            cwd: cwd.to_path_buf(),
            config_dir: cwd.join(".meccha-test"),
            loaded,
            abilities: Default::default(),
            system_prompt: "test".to_string(),
            permissions: permissions.clone(),
            hooks: Arc::new(HookEngine::default()),
            mcp: Arc::new(McpManager::default()),
            agents: crate::context::builtin_agents().into_iter().map(|a| (a.name.clone(), a)).collect(),
            auto_verify: false,
            verbose: false,
            interactive: false,
            unattended: false,
            max_turns,
            max_total_tokens: None,
            max_budget_usd: None,
            app_config: AppConfigFile::default(),
            session_start_context: None,
            add_dirs: vec![],
            initial_permission_mode: PermissionMode::BypassPermissions,
            plan: Arc::new(plan),
        })
    }

    #[test]
    fn agent_tool_schema_exposes_its_capabilities() {
        let defs = builtin_tool_defs();
        let agent = defs.iter().find(|d| d.name == "Agent").expect("Agent tool");
        let props = agent.input_schema["properties"].as_object().expect("properties");
        // Background agents (reports arrive as <agent-report> messages,
        // AgentWait blocks for them) and worktree isolation (the Worktree
        // tool lands the work) are both supported.
        for key in ["resume", "output_schema", "skills", "max_turns", "subagent_type", "prompt", "run_in_background", "isolation"] {
            assert!(props.contains_key(key), "missing Agent property {key}");
        }
        assert_eq!(props["isolation"]["enum"], json!(["none", "worktree"]));
        assert!(defs.iter().any(|d| d.name == "AgentWait") && defs.iter().any(|d| d.name == "Worktree"));
        for absent in ["background", "worktree"] {
            assert!(!props.contains_key(absent), "unexpected Agent property {absent}");
        }
    }

    #[tokio::test]
    async fn a_look_at_a_file_leaves_the_others_of_one_answer_room() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        // On this one thread: the look ends only once the other has gone on.
        static WENT_ON: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
        static TOLD: std::sync::Condvar = std::sync::Condvar::new();
        let look = aside(&ctx, json!({}), |_, _| {
            let waited = TOLD.wait_timeout_while(WENT_ON.lock().unwrap(), std::time::Duration::from_secs(20), |on| !*on).unwrap();
            ToolOutcome::ok(if waited.1.timed_out() { "alone" } else { "beside" })
        });
        let other = async {
            *WENT_ON.lock().unwrap() = true;
            TOLD.notify_all();
        };
        assert_eq!(tokio::join!(look, other).0.output, "beside");
        // One that breaks says so and takes nothing with it.
        let broken = aside(&ctx, json!({}), |_, _| panic!("a broken file")).await;
        assert!(broken.is_error && broken.output.contains("broke off"), "{}", broken.output);
    }

    #[tokio::test]
    async fn write_read_edit_round_trip_and_undo() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let out = execute_tool(&ctx, "Write", &json!({"file_path": "a.txt", "content": "one\ntwo\n"})).await;
        assert!(!out.is_error, "{}", out.output);
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "one\ntwo\n");

        let read = execute_tool(&ctx, "Read", &json!({"file_path": "a.txt"})).await;
        assert!(read.output.contains("1\tone"));
        let edit = execute_tool(&ctx, "Edit", &json!({"file_path": "a.txt", "old_string": "two", "new_string": "three"})).await;
        assert!(!edit.is_error, "{}", edit.output);
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "one\nthree\n");

        let undo = undo_last_checkpoint(&ctx, false).unwrap().to_string();
        assert!(undo.contains("Restored"));
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "one\ntwo\n");
    }

    #[tokio::test]
    async fn undoing_never_takes_a_later_change_by_someone_else_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        open_checkpoints(&ctx.state, &ctx.session_dir);
        let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
        fs::write(&a, "one\n").unwrap();
        assert!(!execute_tool(&ctx, "Read", &json!({"file_path": "a.txt"})).await.is_error);
        assert!(!execute_tool(&ctx, "Edit", &json!({"file_path": "a.txt", "old_string": "one", "new_string": "two"})).await.is_error);
        assert!(!execute_tool(&ctx, "Write", &json!({"file_path": "b.txt", "content": "made\n"})).await.is_error);
        // The person edits one of them, and the session is resumed.
        fs::write(&a, "two\nmine\n").unwrap();
        let again = ToolContext { state: Arc::new(AppState::default()), ..ctx.clone() };
        open_checkpoints(&again.state, &again.session_dir);
        let undone = rewind_checkpoints(&again, 2).unwrap();
        assert_eq!((undone.count(), undone.kept(), undone.files()), (1, vec![a.clone()], vec![(b.clone(), true)]));
        assert_eq!(fs::read_to_string(&a).unwrap(), "two\nmine\n");
        assert!(undone.to_string().contains("Left alone"), "{undone}");
        // Still there to undo on purpose, and then what it replaces is kept.
        assert_eq!(undo_last_checkpoint(&again, false).unwrap().kept(), vec![a.clone()]);
        let forced = undo_last_checkpoint(&again, true).unwrap();
        assert_eq!(fs::read_to_string(&a).unwrap(), "one\n");
        assert_eq!(fs::read_to_string(&forced.copies[0].1).unwrap(), "two\nmine\n");
        assert!(again.state.checkpoints.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_formatter_run_by_a_hook_is_part_of_the_change_and_a_failed_undo_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let a = dir.path().join("a.txt");
        assert!(!execute_tool(&ctx, "Write", &json!({"file_path": "a.txt", "content": "x\n"})).await.is_error);
        let sealed = ctx.state.sealed_edits();
        fs::write(&a, "x formatted\n").unwrap();
        ctx.state.reseal_changed(&sealed);
        // A folder now has the file's name: the undo fails, the entry stays.
        fs::remove_file(&a).unwrap();
        fs::create_dir_all(a.join("inside")).unwrap();
        assert!(undo_last_checkpoint(&ctx, true).is_err());
        assert_eq!(ctx.state.checkpoints.lock().unwrap().len(), 1);
        fs::remove_dir_all(&a).unwrap();
        fs::write(&a, "x formatted\n").unwrap();
        assert_eq!(undo_last_checkpoint(&ctx, false).unwrap().files(), vec![(a.clone(), true)]);
        assert!(!a.exists());
    }

    #[tokio::test]
    async fn rewind_restores_multiple_checkpoints() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let write = execute_tool(&ctx, "Write", &json!({"file_path": "a.txt", "content": "v1\n"})).await;
        assert!(!write.is_error, "{}", write.output);
        let read = execute_tool(&ctx, "Read", &json!({"file_path": "a.txt"})).await;
        assert!(!read.is_error, "{}", read.output);
        let edit = execute_tool(&ctx, "Edit", &json!({"file_path": "a.txt", "old_string": "v1", "new_string": "v2"})).await;
        assert!(!edit.is_error, "{}", edit.output);
        let write2 = execute_tool(&ctx, "Write", &json!({"file_path": "b.txt", "content": "new\n"})).await;
        assert!(!write2.is_error, "{}", write2.output);
        assert!(list_checkpoints(&ctx).contains("a.txt"));
        let rewind = rewind_checkpoints(&ctx, 3).unwrap().to_string();
        assert!(rewind.contains("Rewound 3"), "{rewind}");
        assert!(!dir.path().join("b.txt").exists());
        // Rewinding all three also removes the originally created a.txt.
        assert!(!dir.path().join("a.txt").exists());
    }

    #[tokio::test]
    async fn tool_search_names_what_it_did_not_load() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let some = execute_tool(&ctx, "ToolSearch", &json!({"query": "jupyter notebook", "max_results": 3})).await.output;
        assert!(some.starts_with("## NotebookEdit") && some.contains("Also near it:\n- "), "{some}");
        assert_eq!(some.lines().filter(|l| l.starts_with("- ")).count(), 2, "{some}");
        assert_eq!(ctx.state.loaded_tools.lock().unwrap().len(), 1, "only what came whole counts as loaded");
    }

    #[tokio::test]
    async fn tool_search_loads_matching_tool_schemas() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let result = execute_tool(&ctx, "ToolSearch", &json!({"query": "select:WebSearch"})).await;
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("## WebSearch"));
        assert!(result.output.contains("Input schema:"));
        assert!(ctx.state.loaded_tools.lock().unwrap().contains("WebSearch"));
    }

    #[tokio::test]
    async fn v11_env_files_are_read_with_their_values_as_stand_ins() {
        let dir = tempfile::tempdir().unwrap();
        let value = format!("v11{}", uuid::Uuid::new_v4().simple());
        std::fs::write(dir.path().join(".env"), format!("DATABASE_HOST=db.internal\nSTRIPE_KEY={value}\n")).unwrap();
        std::fs::write(dir.path().join(".env.example"), "EXAMPLE=1").unwrap();
        let ctx = test_context(dir.path());
        let read = execute_tool(&ctx, "Read", &json!({"file_path": ".env"})).await;
        assert!(!read.is_error, "{}", read.output);
        assert!(!read.output.contains(&value) && read.output.contains("‹secret:STRIPE_KEY"), "{}", read.output);
        // `cat` sees the same stand-ins (the block it replaces was one `cat` away).
        let cat = execute_tool(&ctx, "Bash", &json!({"command": "cat .env"})).await;
        assert!(!cat.output.contains(&value), "{}", cat.output);
        // And the agent can still use the value: it comes back at execution.
        let standin = read.output.lines().find_map(|l| l.split("STRIPE_KEY=").nth(1)).unwrap().trim().to_string();
        let out = execute_tool(&ctx, "Bash", &json!({"command": format!("printf %s '{standin}' > used.txt")})).await;
        assert!(!out.is_error, "{}", out.output);
        assert_eq!(std::fs::read_to_string(dir.path().join("used.txt")).unwrap(), value);
        let allowed = execute_tool(&ctx, "Read", &json!({"file_path": ".env.example"})).await;
        assert!(!allowed.is_error, "{}", allowed.output);
    }

    /// Checks written as objects, as models recorded here sent them: what
    /// holds a command counts, and of the rest it is said that it does not.
    #[tokio::test]
    async fn checks_of_a_charter_written_as_objects_are_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let send = |oracles: Value| json!({"goal": "Build the car", "criteria": [{"text": "It loads"}], "charter": {"estimate": "~5h", "oracles": oracles}});
        let kept = || ctx.state.mission.lock().unwrap().as_ref().unwrap().ext.charter.clone().unwrap().oracles;
        for (sent, command) in [
            (json!([{"kind": "command", "command": "npx --yes gltf-validator dist/car.glb"}]), "npx --yes gltf-validator dist/car.glb"),
            (json!([{"kind": "command", "check": "node tools/replay.mjs"}]), "node tools/replay.mjs"),
            (json!(["cargo test"]), "cargo test"),
        ] {
            let out = execute_tool(&ctx, "GoalUpdate", &send(sent)).await;
            assert!(!out.is_error && !out.output.contains("left out"), "{}", out.output);
            assert_eq!(kept(), [command]);
        }
        let out = execute_tool(&ctx, "GoalUpdate", &send(json!([
            {"kind": "command", "command": "blender -b car.blend"},
            {"kind": "golden", "golden": "renders/front.png"},
        ]))).await;
        assert_eq!(kept(), ["blender -b car.blend"]);
        assert!(out.output.contains("charter.oracles[1] was left out") && !out.output.contains("oracles[0]"), "{}", out.output);
        // Nothing in it can be run: the checks there are stay.
        let out = execute_tool(&ctx, "GoalUpdate", &send(json!([{"kind": "golden", "golden": "screenshots compared by critic subagent"}]))).await;
        assert!(out.output.contains("charter.oracles[0] was left out"), "{}", out.output);
        assert_eq!(kept(), ["blender -b car.blend"]);
        execute_tool(&ctx, "GoalUpdate", &send(json!([]))).await;
        assert!(kept().is_empty());
    }

    #[tokio::test]
    async fn goal_update_and_ledgers_persist_to_session_state() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let created = execute_tool(
            &ctx,
            "GoalUpdate",
            &json!({
                "goal": "Investigate the target",
                "criteria": [{"text": "Map endpoints", "status": "pending"}],
                "nextSteps": ["Enumerate routes"]
            }),
        )
        .await;
        assert!(!created.is_error, "{}", created.output);
        let _ = execute_tool(&ctx, "TaskCreate", &json!({"subject": "Scan host", "description": "d"})).await;
        let _ = execute_tool(
            &ctx,
            "TodoWrite",
            &json!({"todos": [{"content": "Write notes", "status": "in_progress", "activeForm": "writing notes"}]}),
        )
        .await;
        let saved = harness::SessionState::load(&ctx.session_dir);
        assert_eq!(saved.mission.as_ref().unwrap().goal, "Investigate the target");
        assert_eq!(saved.tasks.len(), 1);
        assert_eq!(saved.todos.len(), 1);
        assert_eq!(saved.next_task_id, 2);
        let done = json!({
            "criteria": [{"text": "Map endpoints", "status": "done", "evidence": "GET /health returned 200", "check": "test -s endpoints.txt"}],
            "facts": ["Service exposes /health"],
            "nextSteps": [],
            "status": "done"
        });
        // Meccha runs the criterion's check itself: it fails, so nothing is recorded.
        let refused = execute_tool(&ctx, "GoalUpdate", &done).await;
        assert!(refused.is_error && refused.output.contains("exited 1"), "{}", refused.output);
        let saved = harness::SessionState::load(&ctx.session_dir);
        assert_eq!(saved.mission.as_ref().unwrap().status, "active");
        assert!(saved.mission.as_ref().unwrap().facts.is_empty());
        assert_eq!(saved.mission.as_ref().unwrap().measured.checks[0].passed, false);
        std::fs::write(dir.path().join("endpoints.txt"), "/health\n").unwrap();
        let update = execute_tool(&ctx, "GoalUpdate", &done).await;
        assert!(!update.is_error, "{}", update.output);
        let saved = harness::SessionState::load(&ctx.session_dir);
        let mission = saved.mission.as_ref().unwrap();
        assert_eq!(mission.status, "done");
        assert!(mission.criteria[0].is_met());
        assert!(mission.measured.checks[0].passed);
    }

    #[tokio::test]
    async fn todo_and_tasks_work() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let out = execute_tool(
            &ctx,
            "TodoWrite",
            &json!({"todos": [{"content": "write tests", "status": "in_progress", "activeForm": "writing tests"}]}),
        )
        .await;
        assert!(!out.is_error);
        assert!(out.output.contains("write tests"));
        let created = execute_tool(&ctx, "TaskCreate", &json!({"subject": "Do it", "description": "desc"})).await;
        assert!(created.output.contains("T1"));
        let updated = execute_tool(&ctx, "TaskUpdate", &json!({"taskId": "T1", "status": "completed"})).await;
        assert!(updated.output.contains("completed"));
    }

    // Every action a tool offers is answered by something of its own, never as
    // one that does not exist. (The browser's are called in `pilot::tests`.)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_action_a_tool_offers_is_there() {
        // These ask for something first, whatever the action.
        const FIRST: &[(&str, &str)] = &[("Board", "a mission"), ("Talk", "a mission"), ("Computer", "a desktop"), ("Terminal", "an open terminal"), ("Debug", "a debugged program"), ("Worktree", "a worktree")];
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let (mut wrong, mut judged) = (Vec::new(), 0);
        for def in builtin_tool_defs() {
            let props = &def.input_schema["properties"];
            let Some(actions) = props["action"]["enum"].as_array() else { continue };
            let answer = |action: String| {
                // Only what must be there: nothing is clicked, fetched or run.
                let mut input = json!({});
                for k in def.input_schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    input[k] = match props[k]["type"].as_str() {
                        Some("integer" | "number") => json!(1),
                        Some("boolean") => json!(false),
                        Some("array") => json!([]),
                        Some("object") => json!({}),
                        _ => props[k]["enum"].get(0).cloned().unwrap_or(json!("1")),
                    };
                }
                input["action"] = json!(action);
                let (ctx, name) = (&ctx, def.name.clone());
                async move {
                    // One still at work after this is certainly there.
                    let out = tokio::time::timeout(std::time::Duration::from_secs(20), execute_tool(ctx, &name, &input)).await;
                    out.map_or_else(|_| format!("{action} at work"), |o| o.output)
                }
            };
            let nothing = answer("no_such_thing".into()).await;
            for action in actions.iter().filter_map(Value::as_str) {
                let said = answer(action.into()).await;
                println!("{} {action}: {}", def.name, said.chars().take(140).collect::<String>().replace('\n', " / "));
                let same = said == nothing.replace("no_such_thing", action);
                judged += usize::from(!same);
                let asks_first = same && !nothing.contains("no_such_thing") && FIRST.iter().any(|(n, _)| *n == def.name);
                if said.to_lowercase().contains("not implemented") || (same && !asks_first) {
                    wrong.push(format!("{} {action}: {said}", def.name));
                }
            }
        }
        assert!(wrong.is_empty() && judged > 40, "{judged} judged\n{}", wrong.join("\n"));
    }

    #[test]
    fn definitions_are_unique_and_have_object_schemas() {
        let defs = builtin_tool_defs();
        let mut names = HashSet::new();
        for def in &defs {
            assert!(names.insert(def.name.clone()), "duplicate {}", def.name);
            assert_eq!(def.input_schema["type"], "object", "{}", def.name);
        }
        assert!(defs.len() >= 20);
    }

    #[allow(dead_code)]
    fn _keep_imports(_: LoadOptions, _: SettingSources) {}

    #[test]
    fn an_argument_under_a_name_that_can_only_mean_one_is_taken() {
        let edit = json!({"type": "object", "properties": {"old_string": {"type": "string"}, "new_string": {"type": "string"}, "all": {"type": "boolean"}}, "required": ["old_string", "new_string"]});
        let schema = json!({"type": "object", "properties": {"edits": {"type": "array", "items": edit}}, "required": ["edits"]});
        let through = |edit: Value| {
            let mut input = json!({"edits": [edit]});
            coerce_to_schema(&mut input, &schema);
            input["edits"][0].clone()
        };
        assert_eq!(through(json!({"old_string": "a", "new_text": "b"})), json!({"old_string": "a", "new_string": "b"}));
        // Two that are unknown or missing, another kind, no word in common,
        // or nothing missing: the tool says what it lacks.
        for odd in [json!({"old_string": "a", "new_text": "b", "note": "c"}), json!({"new_text": "b"}), json!({"old_string": "a", "new_text": 3}), json!({"old_string": "a", "replacement": "b"}), json!({"old_string": "a", "new_string": "b", "new_text": "c"})] {
            assert_eq!(through(odd.clone()), odd);
        }
    }

    #[test]
    fn tool_arguments_are_coerced_to_the_schema_only_when_unambiguous() {
        let schema = json!({"type": "object", "properties": {
            "run_in_background": {"type": "boolean"},
            "timeout": {"type": "integer"},
            "command": {"type": "string"},
            "edits": {"type": "array", "items": {"type": "object", "properties": {"replace_all": {"type": "boolean"}}}},
        }});
        let mut input = json!({"run_in_background": "True", "timeout": " 5000 ", "command": "true", "edits": "[{\"replace_all\": \"false\"}]"});
        coerce_to_schema(&mut input, &schema);
        assert_eq!(input, json!({"run_in_background": true, "timeout": 5000, "command": "true", "edits": [{"replace_all": false}]}));
        let mut typed = json!({"command": 25});
        coerce_to_schema(&mut typed, &schema);
        assert_eq!(typed, json!({"command": "25"}));
        let mut odd = json!({"run_in_background": "maybe", "timeout": "soon"});
        coerce_to_schema(&mut odd, &schema);
        let choice = json!({"properties": {"do": {"type": "string", "enum": ["begin", "end"]}, "to": {"type": "string"}}, "required": ["do"]});
        for (sent, done) in [(json!({"action": "begin", "to": "a.mp4"}), json!({"do": "begin", "to": "a.mp4"})), (json!({"action": "dance"}), json!({"action": "dance"}))] {
            let mut sent = sent;
            coerce_to_schema(&mut sent, &choice);
            assert_eq!(sent, done);
        }
        assert_eq!(odd, json!({"run_in_background": "maybe", "timeout": "soon"}));
    }
}
