//! What stream-json leaves out and somebody who draws the session needs:
//! helpers at work, the last lines of a running command, pictures.

use super::{emit, lock};
use crate::agent::AgentEvent;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

struct Helper {
    parent: String,
    /// It has been told that this one thinks; more of the same is no news.
    thinks: bool,
    tokens: u64,
}

static HELPERS: Mutex<Option<HashMap<String, Helper>>> = Mutex::new(None);

/// The `agent` line of a helper.
fn agent(id: &str, kind: &str, more: Value) {
    let parent = lock(&HELPERS).as_ref().and_then(|all| all.get(id).map(|h| h.parent.clone()));
    let mut event = json!({"type": "agent", "id": id, "parent_id": parent, "kind": kind});
    if let (Some(event), Value::Object(more)) = (event.as_object_mut(), more) {
        event.extend(more);
    }
    emit(event);
}

/// How much a helper of this process wrote, in tokens.
pub(super) fn tokens(id: &str) -> Option<u64> {
    lock(&HELPERS).as_ref()?.get(id).map(|helper| helper.tokens)
}

/// What an agent wrote to another, or that one ended before it read it
/// (`tools::tell`): the `word` line. `fields` is only asked where somebody
/// looks on.
pub(crate) fn word(fields: impl FnOnce() -> Value) {
    if super::on() {
        let mut event = fields();
        event["type"] = json!("word");
        emit(event);
    }
}

/// The last lines of a running command.
pub(super) fn progress(call: &str, tail: &[String]) -> Value {
    let tail: Vec<String> = tail.iter().map(|line| crate::input::strip_terminal_sequences(line)).collect();
    json!({"type": "progress", "tool_use_id": call, "tail": tail})
}

/// Whether this is news of the helper: every piece of a thought is not.
fn news(id: &str, thinks: bool) -> bool {
    let mut all = lock(&HELPERS);
    let Some(helper) = all.as_mut().and_then(|all| all.get_mut(id)) else { return true };
    let before = std::mem::replace(&mut helper.thinks, thinks);
    !(before && thinks)
}

/// A step that waited for the person's words did not fail, and it did not run
/// either: a window is told both (`not_run`). The model and its reviewers read
/// it in the text.
pub(crate) fn held_is_no_failure(content: &mut [Value]) {
    for block in content {
        if block["type"] == "tool_result" && block["content"].as_str().is_some_and(|said| said.starts_with(crate::agent::THEY_WROTE_FIRST)) {
            block["is_error"] = json!(false);
            block["not_run"] = json!(true);
        }
    }
}

pub(crate) fn also(event: &AgentEvent) {
    match event {
        AgentEvent::SubagentStart { id, agent_type, description, model, parent_id } => {
            lock(&HELPERS).get_or_insert_with(HashMap::new).insert(id.clone(), Helper { parent: parent_id.clone(), thinks: false, tokens: 0 });
            agent(id, "start", json!({"agent_type": agent_type, "description": description, "model": model}));
        }
        AgentEvent::SubagentActivity { id, agent_type, kind, name, text, is_error } => {
            let thinks = kind == "thinking";
            // Its question is an `ask` of its own.
            if kind != "prompt" && news(id, thinks) {
                let now = if thinks { "" } else { text.as_str() };
                agent(id, "activity", json!({"agent_type": agent_type, "what": kind, "name": name, "now": now, "is_error": is_error}));
            }
        }
        AgentEvent::SubagentTokens { id, tokens } => {
            if let Some(helper) = lock(&HELPERS).as_mut().and_then(|all| all.get_mut(id)) {
                helper.tokens = *tokens;
            }
            agent(id, "activity", json!({"tokens": tokens}));
        }
        AgentEvent::SubagentEnd { id, agent_type, description, status, summary, duration_ms, turns, tool_calls } => {
            agent(id, "end", json!({"agent_type": agent_type, "description": description, "status": status, "summary": summary, "duration_ms": duration_ms, "turns": turns, "tool_calls": tool_calls}));
        }
        AgentEvent::ToolProgress { call, tail } => emit(progress(call, tail)),
        AgentEvent::Reading(far) => emit(json!({"type": "reading", "read": far.map(|f| f.0), "of": far.map(|f| f.1)})),
        AgentEvent::Looking { id, why, what, lines, over } => emit(json!({"type": "looking", "id": id, "why": why, "what": what, "lines": lines, "over": over})),
        AgentEvent::View(view) => {
            let mut event = json!({"type": "view"});
            if let (Some(event), Ok(Value::Object(view))) = (event.as_object_mut(), serde_json::to_value(view)) {
                event.extend(view);
            }
            emit(event);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_that_waited_did_not_fail_and_did_not_run() {
        let held = format!("{}sent a message before this call began.", crate::agent::THEY_WROTE_FIRST);
        let mut content = [
            json!({"type": "tool_result", "tool_use_id": "a", "content": held, "is_error": true}),
            json!({"type": "tool_result", "tool_use_id": "b", "content": "no such file", "is_error": true}),
            json!({"type": "text", "text": held}),
        ];
        held_is_no_failure(&mut content);
        assert_eq!((&content[0]["is_error"], &content[0]["not_run"]), (&json!(false), &json!(true)));
        assert_eq!((&content[1]["is_error"], &content[1]["not_run"]), (&json!(true), &Value::Null));
        assert_eq!(content[2]["not_run"], Value::Null);
    }
}
