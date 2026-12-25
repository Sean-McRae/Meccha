//! Tools loaded in mid-session. The tool list opens the prompt, so a tool
//! added to it makes the server read everything again. A tool ToolSearch
//! loaded therefore stays off the list until the history is rewritten
//! anyway; until then the model calls it through ToolSearch, which every
//! API format takes (only one has a way of its own to add tools later).
//! Everywhere else (permissions, hooks, the transcript, what is shown) such
//! a call is a call of the tool itself: it is unwrapped as it arrives and
//! wrapped again when the history is sent.

use crate::provider::{Block, Message};
use serde_json::{json, Value};
use std::collections::HashSet;

const CARRIER: &str = "ToolSearch";

/// Turn a call that came through ToolSearch into a call of the tool it
/// names, and return that name. `usable` gives the exact name of a tool this
/// agent may use; a call of any other stays as it is and is refused.
pub fn unwrap(block: &mut Block, usable: impl Fn(&str) -> Option<String>) -> Option<String> {
    let Block::ToolUse { name, input, .. } = block else { return None };
    if name != CARRIER {
        return None;
    }
    let tool = usable(input.get("tool")?.as_str()?.trim()).filter(|tool| tool != CARRIER)?;
    let inner = match input.get("input") {
        // Some models write nested arguments as text.
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
        Some(other) => other.clone(),
        None => json!({}),
    };
    *name = tool.clone();
    *input = inner;
    Some(tool)
}

/// The calls of `loaded` tools that are not in the list, as they were made.
pub fn wrap(messages: &mut [Message], loaded: &HashSet<String>, listed: impl Fn(&str) -> bool) {
    let off_list: HashSet<&String> = loaded.iter().filter(|name| !listed(name)).collect();
    if off_list.is_empty() || !listed(CARRIER) {
        return;
    }
    for block in messages.iter_mut().flat_map(|m| &mut m.content) {
        if let Block::ToolUse { name, input, .. } = block {
            if off_list.contains(name) {
                *input = json!({"tool": name, "input": input});
                *name = CARRIER.to_string();
            }
        }
    }
}
