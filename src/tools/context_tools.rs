//! `ContextStatus` and `Handoff`: let an agent manage its own context
//! window instead of being surprised by compaction.
//!
//! The agent loop publishes the window's state when a ContextStatus call is
//! about to run, and applies what the tools ask for (clearing tool results,
//! a handoff) before its next model call, since only it holds the history.

use super::{ToolContext, ToolOutcome};
use crate::provider::{Block, Message, ToolDef};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Clone, Debug, Default)]
struct Snapshot {
    used: usize,
    window: usize,
    turns: usize,
    messages: usize,
    /// (tool_use id, tool name, chars), largest first.
    largest: Vec<(String, String, usize)>,
    compactions: usize,
}

#[derive(Default)]
struct Requests {
    clears: Vec<String>,
    handoff: Option<String>,
    /// Short notes the model wrote for itself; carried verbatim across the
    /// next compaction and every one after it.
    notes: Vec<String>,
    /// What the session is to be called from now on.
    title: Option<String>,
}

static SNAPSHOTS: Mutex<Option<HashMap<String, Snapshot>>> = Mutex::new(None);
static REQUESTS: Mutex<Option<HashMap<String, Requests>>> = Mutex::new(None);

const CLEARED_PREFIX: &str = "[Meccha: output cleared by the agent to save context:";

/// Record the window's state for `session` (called by the agent loop).
pub fn publish(session: &str, messages: &[Message], used: usize, window: usize, turns: usize) {
    let mut names: HashMap<&str, &str> = HashMap::new();
    let mut results: Vec<(String, String, usize)> = Vec::new();
    for block in messages.iter().flat_map(|m| &m.content) {
        match block {
            Block::ToolUse { id, name, .. } => {
                names.insert(id.as_str(), name.as_str());
            }
            Block::ToolResult { tool_use_id, content, .. } if !content.starts_with(CLEARED_PREFIX) && !content.starts_with(crate::compaction::MASKED_PREFIX) => {
                let name = names.get(tool_use_id.as_str()).copied().unwrap_or("?").to_string();
                results.push((tool_use_id.clone(), name, content.chars().count()));
            }
            _ => {}
        }
    }
    results.sort_by_key(|r| std::cmp::Reverse(r.2));
    results.truncate(8);
    let compactions = crate::compaction::next_compaction_number(messages).saturating_sub(1);
    SNAPSHOTS
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(session.to_string(), Snapshot { used, window, turns, messages: messages.len(), largest: results, compactions });
}

pub fn status_def() -> ToolDef {
    ToolDef::new(
        "ContextStatus",
        "Report your context window: tokens used and left, the point where Meccha compacts automatically, how many messages and compactions so far, and the largest tool results still in context with their ids. Pass clear with some of those ids to replace their content with a one-line note (re-run or re-read later if needed). Pass note to write one line to yourself that is carried verbatim across compaction and every compaction after it. Use it when a long task fills the window, before deciding to Handoff.",
        json!({
            "type": "object",
            "properties": {
                "clear": {"type": "array", "items": {"type": "string"}, "description": "Tool-result ids (from a previous ContextStatus) to clear from context."},
                "note": {"type": "string", "description": "One short note to yourself, kept word for word across compaction (for example the open decision, the failing test, the next exact step)."},
                "title": {"type": "string", "description": "What this session is called from now on."}
            }
        }),
    )
}

pub fn handoff_def() -> ToolDef {
    ToolDef::new(
        "Handoff",
        "End this context window deliberately and continue in a fresh one: everything so far is replaced by your summary (plus the mission ledger, which survives as always). Use it at a natural break when the window is getting full, instead of waiting for automatic compaction. Write the summary for yourself: goal, what is done and verified (with evidence), decisions, files touched, and exact next steps.",
        json!({
            "type": "object",
            "properties": {
                "summary": {"type": "string", "description": "What the next context must know: goal, state, findings with evidence, decisions, files."},
                "next_steps": {"type": "array", "items": {"type": "string"}, "description": "The concrete next actions, in order."},
                "keep_files": {"type": "array", "items": {"type": "string"}, "description": "Paths to re-read first in the new context."}
            },
            "required": ["summary"]
        }),
    )
}

pub fn status<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(status_unboxed(ctx, input))
}

async fn status_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let snapshot = SNAPSHOTS.lock().unwrap().as_ref().and_then(|m| m.get(&ctx.session_id).cloned()).unwrap_or_default();
    let window = if snapshot.window > 0 { snapshot.window } else { ctx.runtime.context_window };
    let window = window.max(1);
    let threshold = window.max(8_000) * 4 / 5;
    let mut out = format!(
        "Context: {} of {} tokens used ({}%), {} left. Automatic compaction starts near {} tokens.\nMessages: {} · model calls this turn: {} · compactions so far: {}.",
        super::thousands(snapshot.used),
        super::thousands(window),
        snapshot.used * 100 / window,
        super::thousands(window.saturating_sub(snapshot.used)),
        super::thousands(threshold),
        snapshot.messages,
        snapshot.turns,
        snapshot.compactions
    );
    let spent = ctx.state.total_usage();
    out.push_str(&format!(
        "\nThis session so far, helpers included: {} tokens read, {} of them from the cache, and {} written.",
        super::thousands((spent.input_tokens + spent.cache_creation_input_tokens + spent.cache_read_input_tokens) as usize),
        super::thousands(spent.cache_read_input_tokens as usize),
        super::thousands(spent.output_tokens as usize)
    ));
    if let Some(title) = input.get("title").and_then(|v| v.as_str()).map(str::trim).filter(|t| !t.is_empty()) {
        if ctx.depth == 0 {
            let title = super::truncate_text(title, 120);
            REQUESTS.lock().unwrap().get_or_insert_with(HashMap::new).entry(ctx.session_id.clone()).or_default().title = Some(title.clone());
            out.push_str(&format!("\nThis session is called \"{title}\" from your next step on."));
        } else {
            out.push_str("\nOnly the main agent names the session.");
        }
    }
    if !snapshot.largest.is_empty() {
        out.push_str("\nLargest tool results in context (id · tool · ~tokens):");
        for (id, name, chars) in &snapshot.largest {
            out.push_str(&format!("\n- {id} · {name} · ~{}", super::thousands(chars / 4)));
        }
    }
    let wanted: Vec<String> = input
        .get("clear")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    if !wanted.is_empty() {
        let known: Vec<&String> = wanted.iter().filter(|id| snapshot.largest.iter().any(|(k, _, _)| k == *id) || id.starts_with("toolu")).collect();
        let count = known.len();
        let mut guard = REQUESTS.lock().unwrap();
        let entry = guard.get_or_insert_with(HashMap::new).entry(ctx.session_id.clone()).or_default();
        entry.clears.extend(known.into_iter().cloned());
        out.push_str(&format!("\nClearing {count} tool result{} before your next step.", if count == 1 { "" } else { "s" }));
    } else {
        out.push_str("\nTo free space: ContextStatus(clear=[ids]) drops those results; Handoff(summary, next_steps) starts a fresh window from your summary.");
    }
    if let Some(note) = keep_note(&ctx.session_id, input) {
        out.push_str(&format!("\nNote kept across compaction: \"{note}\""));
    }
    out.push_str("\nContextStatus(note=\"…\") keeps a line to yourself word for word across compaction.");
    ToolOutcome::ok(out)
}

/// What `session` is to be called, taken once.
pub fn take_title(session: &str) -> Option<String> {
    REQUESTS.lock().unwrap().as_mut()?.get_mut(session)?.title.take()
}

fn note_of(input: &Value) -> Option<String> {
    let note = input.get("note").and_then(|v| v.as_str()).map(str::trim).filter(|n| !n.is_empty())?;
    Some(super::truncate_text(&note.split_whitespace().collect::<Vec<_>>().join(" "), 600))
}

/// The notes that `messages` show being written: after a kill they are all
/// there is of those not summed up yet.
pub fn noted_in(messages: &[Message]) -> Vec<String> {
    messages.iter().flat_map(|m| &m.content).filter_map(|block| match block {
        Block::ToolUse { name, input, .. } if name == "ContextStatus" => note_of(input),
        _ => None,
    }).collect()
}

/// Keep the note in `input` for the next compactions of `session`, and give
/// it as it is kept.
pub fn keep_note(session: &str, input: &Value) -> Option<String> {
    let note = note_of(input)?;
    let mut guard = REQUESTS.lock().unwrap();
    let entry = guard.get_or_insert_with(HashMap::new).entry(session.to_string()).or_default();
    if !entry.notes.iter().any(|n| n == &note) {
        entry.notes.push(note.clone());
    }
    let over = entry.notes.len().saturating_sub(50);
    entry.notes.drain(..over);
    Some(note)
}

pub fn handoff<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(handoff_unboxed(ctx, input))
}

async fn handoff_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let summary = input.get("summary").and_then(|v| v.as_str()).unwrap_or("").trim();
    if summary.is_empty() {
        return ToolOutcome::err("Handoff requires a non-empty 'summary': what the next context window must know.");
    }
    let list = |key: &str| -> Vec<String> {
        input.get(key).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    let mut text = summary.to_string();
    let steps = list("next_steps");
    if !steps.is_empty() {
        text.push_str("\n\n## Next steps\n");
        for (i, step) in steps.iter().enumerate() {
            text.push_str(&format!("{}. {step}\n", i + 1));
        }
    }
    let files = list("keep_files");
    if !files.is_empty() {
        text.push_str("\n## Re-read first\n");
        for file in &files {
            text.push_str(&format!("- {file}\n"));
        }
    }
    let mut guard = REQUESTS.lock().unwrap();
    guard.get_or_insert_with(HashMap::new).entry(ctx.session_id.clone()).or_default().handoff = Some(text);
    ToolOutcome::ok("Handoff recorded. Before your next step this context window is replaced by your summary; continue from it.")
}

/// Clear the tool results asked for in `session`'s history; returns how
/// many were cleared.
pub fn apply_clears(session: &str, messages: &mut [Message]) -> usize {
    let ids = {
        let mut guard = REQUESTS.lock().unwrap();
        match guard.as_mut().and_then(|m| m.get_mut(session)) {
            Some(req) if !req.clears.is_empty() => std::mem::take(&mut req.clears),
            _ => return 0,
        }
    };
    let mut cleared = 0;
    for block in messages.iter_mut().flat_map(|m| m.content.iter_mut()) {
        if let Block::ToolResult { tool_use_id, content, .. } = block {
            if ids.contains(tool_use_id) && !content.starts_with(CLEARED_PREFIX) {
                *content = format!("{CLEARED_PREFIX} {} chars. Re-run the call or re-read the file if you need it again.]", super::thousands(content.chars().count()));
                cleared += 1;
            }
        }
    }
    cleared
}

pub fn handoff_pending(session: &str) -> bool {
    REQUESTS.lock().unwrap().as_ref().and_then(|m| m.get(session)).is_some_and(|r| r.handoff.is_some())
}

/// The notes written so far for `session`, oldest first, taken once (they
/// are embedded in the compaction summary and carried on from there).
pub fn take_notes(session: &str) -> Vec<String> {
    REQUESTS
        .lock()
        .unwrap()
        .as_mut()
        .and_then(|m| m.get_mut(session))
        .map(|r| std::mem::take(&mut r.notes))
        .unwrap_or_default()
}

pub fn take_handoff(session: &str) -> Option<String> {
    REQUESTS.lock().unwrap().as_mut().and_then(|m| m.get_mut(session)).and_then(|r| r.handoff.take())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};

    #[test]
    fn publish_lists_the_largest_results_and_clears_apply() {
        let mut messages = vec![
            Message::user_text("go"),
            Message::assistant_blocks(vec![
                Block::ToolUse { id: "toolu_a".into(), name: "Read".into(), input: json!({}) },
                Block::ToolUse { id: "toolu_b".into(), name: "Bash".into(), input: json!({}) },
            ]),
            Message::user_blocks(vec![
                Block::ToolResult { tool_use_id: "toolu_a".into(), content: "x".repeat(9_000), is_error: false },
                Block::ToolResult { tool_use_id: "toolu_b".into(), content: "y".repeat(100), is_error: false },
            ]),
        ];
        publish("ctx-test-1", &messages, 5_000, 100_000, 3);
        let snap = SNAPSHOTS.lock().unwrap().as_ref().unwrap()["ctx-test-1"].clone();
        assert_eq!(snap.largest[0], ("toolu_a".to_string(), "Read".to_string(), 9_000));
        REQUESTS.lock().unwrap().get_or_insert_with(HashMap::new).entry("ctx-test-1".into()).or_default().clears.push("toolu_a".into());
        assert_eq!(apply_clears("ctx-test-1", &mut messages), 1);
        let Block::ToolResult { content, .. } = &messages[2].content[0] else { panic!() };
        assert!(content.starts_with(CLEARED_PREFIX) && content.contains("9,000"), "{content}");
        assert_eq!(apply_clears("ctx-test-1", &mut messages), 0);
    }

    /// The model calls ContextStatus, then Handoff; the next request starts
    /// from the handoff summary instead of the old history, with no
    /// summarizer call.
    #[tokio::test]
    async fn handoff_replaces_the_history_with_the_models_summary() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![
            Reply::Tool { name: "ContextStatus".into(), input: json!({}) },
            Reply::Tool { name: "Handoff".into(), input: json!({"summary": "HANDOFF-SUMMARY: parser fixed, tests pass", "next_steps": ["write docs"]}) },
            Reply::Text("continuing".into()),
        ])
        .await;
        let runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 100_000, 10);
        let mut agent = crate::agent::test_agent(runtime, dir.path(), "ctx-handoff-test");
        let result = agent.run_turn("do the long task", &None).await;
        assert_eq!(result.result, "continuing", "{result:?}");
        let bodies = server.bodies.lock().unwrap().clone();
        assert_eq!(server.summaries.load(std::sync::atomic::Ordering::SeqCst), 0, "no summarizer call");
        let status_result = bodies[1].to_string();
        assert!(status_result.contains("tokens used"), "{status_result}");
        let last = bodies.last().unwrap().to_string();
        assert!(last.contains("HANDOFF-SUMMARY") && last.contains("write docs"), "{last}");
        assert!(!last.contains("Automatic compaction starts"), "the old tool results are gone: {last}");
    }

    /// A note written through ContextStatus is kept for the next compaction.
    #[tokio::test]
    async fn a_note_written_through_context_status_is_kept_for_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![
            Reply::Tool { name: "ContextStatus".into(), input: json!({"note": "the bug is in lexer.rs line 40"}) },
            Reply::Text("done".into()),
        ])
        .await;
        let runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 100_000, 10);
        let mut agent = crate::agent::test_agent(runtime, dir.path(), "ctx-note-test");
        let result = agent.run_turn("long task", &None).await;
        assert_eq!(result.result, "done", "{result:?}");
        assert_eq!(take_notes("ctx-note-test"), vec!["the bug is in lexer.rs line 40".to_string()]);
        assert!(take_notes("ctx-note-test").is_empty(), "a note is taken once");
    }
}
