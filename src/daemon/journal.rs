//! The step journal: an intent record before each tool call and an outcome
//! record after it, flushed to disk, in the session's files directory. On a
//! restart, an intent with no outcome is classified (see [`classify`]):
//! read-only tools re-run, commands and edits are reported to the agent as
//! interrupted with unknown effects, detached jobs are reattached by PID and
//! start time. The session log already holds the call itself; the journal
//! says whether it started and whether it finished.
//!
//! Only daemon agents journal (an fsync per tool call buys nothing for a
//! session someone is watching).

use crate::provider::{Block, Message, Usage};
use crate::tools::{ToolContext, ToolOutcome};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const JOURNAL_FILE: &str = "journal.jsonl";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    /// A tool call is about to run.
    Intent {
        call_id: String,
        tool: String,
        args_hash: String,
        ts: String,
    },
    /// It returned (or was resolved during recovery, with `recovered`).
    Outcome {
        call_id: String,
        is_error: bool,
        ts: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recovered: Option<String>,
    },
    /// One model call: which model answered and what it cost.
    Turn {
        model: String,
        ts: String,
        #[serde(default)]
        input_tokens: u64,
        #[serde(default)]
        output_tokens: u64,
    },
}

pub fn journal_path(session_dir: &Path) -> PathBuf {
    session_dir.join(JOURNAL_FILE)
}

/// FNV-1a over the canonical JSON of the arguments: enough to tell a retried
/// call from a different one, without storing the arguments twice.
pub fn args_hash(input: &Value) -> String {
    let text = serde_json::to_string(input).unwrap_or_default();
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn journaling(ctx: &ToolContext) -> bool {
    ctx.state.daemon.in_daemon()
}

/// Run one tool call between an intent and an outcome record.
pub async fn run_journaled(ctx: &ToolContext, call_id: &str, name: &str, input: &Value) -> ToolOutcome {
    if !journaling(ctx) {
        return crate::tools::execute_tool(ctx, name, input).await;
    }
    let path = journal_path(&ctx.session_dir);
    let intent = Record::Intent {
        call_id: call_id.to_string(),
        tool: name.to_string(),
        args_hash: args_hash(input),
        ts: super::now_iso(),
    };
    if let Err(err) = super::append_jsonl_synced(&path, &intent) {
        log::warn!("journal intent not written: {err:#}");
    }
    let outcome = crate::tools::execute_tool(ctx, name, input).await;
    let done = Record::Outcome {
        call_id: call_id.to_string(),
        is_error: outcome.is_error,
        ts: super::now_iso(),
        recovered: None,
    };
    if let Err(err) = super::append_jsonl_synced(&path, &done) {
        log::warn!("journal outcome not written: {err:#}");
    }
    outcome
}

/// Record the model that answered one model call (daemon agents only).
pub fn record_turn(state: &crate::tools::AppState, session_dir: &Path, model: &str, usage: &Usage) {
    if !state.daemon.in_daemon() {
        return;
    }
    let record = Record::Turn {
        model: model.to_string(),
        ts: super::now_iso(),
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
    };
    let _ = super::append_jsonl_synced(&journal_path(session_dir), &record);
}

pub fn read(session_dir: &Path) -> Vec<Record> {
    super::read_jsonl(&journal_path(session_dir))
}

/// Intents that have no outcome, by call id.
pub fn open_intents(records: &[Record]) -> HashMap<String, (String, String)> {
    let mut open: HashMap<String, (String, String)> = HashMap::new();
    for record in records {
        match record {
            Record::Intent { call_id, tool, args_hash, .. } => {
                open.insert(call_id.clone(), (tool.clone(), args_hash.clone()));
            }
            Record::Outcome { call_id, .. } => {
                open.remove(call_id);
            }
            Record::Turn { .. } => {}
        }
    }
    open
}

/// Call ids that have an outcome record.
pub fn finished_calls(records: &[Record]) -> HashSet<String> {
    records
        .iter()
        .filter_map(|r| match r {
            Record::Outcome { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect()
}

/// The models recorded, in order of first use.
pub fn models_used(records: &[Record]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for record in records {
        if let Record::Turn { model, .. } = record {
            if out.last() != Some(model) {
                out.push(model.clone());
            }
        }
    }
    out
}

/// What to do with a call the restart found unfinished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// It has no intent record: it never started (the crash came during
    /// hooks or approval). Safe to call again.
    NotStarted,
    /// Read-only: run it again now and use the fresh result.
    Rerun,
    /// A managed background job: reattach by PID and start time.
    Reattach,
    /// A command, edit or delegation that may have half-happened.
    Unknown,
}

/// Tools whose re-run cannot change anything.
pub fn is_read_only(tool: &str, input: &Value) -> bool {
    match tool {
        "Read" | "Glob" | "Grep" | "MemorySearch" | "History" | "CodeMap" | "WebFetch" | "WebSearch" | "ToolSearch" | "ListMcpResourcesTool"
        | "ReadMcpResourceTool" | "TaskGet" | "TaskList" | "BashOutput" => true,
        "Bash" => {
            !input.get("run_in_background").and_then(Value::as_bool).unwrap_or(false)
                && input
                    .get("command")
                    .and_then(Value::as_str)
                    .map(crate::permissions::is_read_only_bash)
                    .unwrap_or(false)
        }
        _ => false,
    }
}

pub fn classify(started: bool, tool: &str, input: &Value) -> Recovery {
    if !started {
        return Recovery::NotStarted;
    }
    if is_read_only(tool, input) {
        return Recovery::Rerun;
    }
    if tool == "Bash" && input.get("run_in_background").and_then(Value::as_bool).unwrap_or(false) {
        return Recovery::Reattach;
    }
    Recovery::Unknown
}

pub const INTERRUPTED_UNKNOWN: &str = "Interrupted by a crash or restart while this call ran: its effects are unknown. Verify the real state (files, git status, processes, logs) before relying on it or running it again.";
pub const NOT_STARTED: &str = "This call never started (the run stopped before it began). Nothing it would have done happened; call it again if it is still needed.";

/// Repair the history of a restarted agent from its journal. Every call the
/// session log left without a result (closed with the generic "did not
/// finish" text on load) gets a precise result: re-run when read-only,
/// reattached when it was a managed job, otherwise "interrupted, effects
/// unknown". Each resolution is journaled, so a second restart does not
/// repeat it. Returns a short report of what was resolved.
pub async fn recover(ctx: &ToolContext, messages: &mut [Message]) -> Vec<String> {
    let records = read(&ctx.session_dir);
    let open = open_intents(&records);
    let finished = finished_calls(&records);
    let mut report = Vec::new();
    // Calls by id, from the assistant messages.
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    for message in messages.iter() {
        for block in &message.content {
            if let Block::ToolUse { id, name, input } = block {
                calls.insert(id.clone(), (name.clone(), crate::expect::without(name, input).into_owned()));
            }
        }
    }
    for message in messages.iter_mut() {
        for block in message.content.iter_mut() {
            let Block::ToolResult { tool_use_id, content, is_error } = block else { continue };
            if !content.starts_with(crate::sessions::DANGLING_RESULT) || finished.contains(tool_use_id.as_str()) {
                continue;
            }
            let Some((tool, input)) = calls.get(tool_use_id.as_str()).cloned() else { continue };
            let recovery = classify(open.contains_key(tool_use_id.as_str()), &tool, &input);
            let (text, error) = match recovery {
                Recovery::NotStarted => (NOT_STARTED.to_string(), true),
                Recovery::Rerun => {
                    let outcome = crate::tools::execute_tool(ctx, &tool, &input).await;
                    (
                        format!("(Re-run after a restart; this read-only call was interrupted the first time.)\n{}", outcome.output),
                        outcome.is_error,
                    )
                }
                Recovery::Reattach => match super::jobs::reattach_report(&ctx.session_dir, &input) {
                    Some(text) => (text, false),
                    None => (INTERRUPTED_UNKNOWN.to_string(), true),
                },
                // With what is known of a command: whether it still runs.
                Recovery::Unknown => (format!("{INTERRUPTED_UNKNOWN}{}", content.strip_prefix(crate::sessions::DANGLING_RESULT).unwrap_or("")), true),
            };
            report.push(format!("{tool} {tool_use_id}: {recovery:?}"));
            *content = text;
            *is_error = error;
            let _ = super::append_jsonl_synced(
                &journal_path(&ctx.session_dir),
                &Record::Outcome {
                    call_id: tool_use_id.clone(),
                    is_error: error,
                    ts: super::now_iso(),
                    recovered: Some(format!("{recovery:?}")),
                },
            );
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn intents_without_outcomes_are_open() {
        let records = vec![
            Record::Intent { call_id: "a".into(), tool: "Read".into(), args_hash: "1".into(), ts: String::new() },
            Record::Outcome { call_id: "a".into(), is_error: false, ts: String::new(), recovered: None },
            Record::Intent { call_id: "b".into(), tool: "Bash".into(), args_hash: "2".into(), ts: String::new() },
            Record::Turn { model: "m1".into(), ts: String::new(), input_tokens: 1, output_tokens: 1 },
            Record::Turn { model: "m2".into(), ts: String::new(), input_tokens: 1, output_tokens: 1 },
        ];
        let open = open_intents(&records);
        assert_eq!(open.len(), 1);
        assert_eq!(open["b"].0, "Bash");
        assert_eq!(models_used(&records), vec!["m1", "m2"]);
    }

    #[test]
    fn replay_classifies_by_what_a_rerun_could_do() {
        assert_eq!(classify(true, "Read", &json!({"file_path": "x"})), Recovery::Rerun);
        assert_eq!(classify(true, "Grep", &json!({"pattern": "x"})), Recovery::Rerun);
        assert_eq!(classify(true, "Bash", &json!({"command": "git status"})), Recovery::Rerun);
        assert_eq!(classify(true, "Bash", &json!({"command": "rm -rf build"})), Recovery::Unknown);
        assert_eq!(classify(true, "Edit", &json!({"file_path": "x"})), Recovery::Unknown);
        assert_eq!(classify(true, "Write", &json!({"file_path": "x"})), Recovery::Unknown);
        assert_eq!(classify(true, "Agent", &json!({"prompt": "x"})), Recovery::Unknown);
        assert_eq!(
            classify(true, "Bash", &json!({"command": "make train", "run_in_background": true})),
            Recovery::Reattach
        );
        // No intent: it never started, whatever it was.
        assert_eq!(classify(false, "Write", &json!({})), Recovery::NotStarted);
    }

    #[test]
    fn argument_hashes_are_stable_and_distinct() {
        assert_eq!(args_hash(&json!({"a": 1})), args_hash(&json!({"a": 1})));
        assert_ne!(args_hash(&json!({"a": 1})), args_hash(&json!({"a": 2})));
    }
}
