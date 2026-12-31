//! Tools loaded in mid-session. The tool list opens the prompt, so a tool
//! added to it makes the server read everything again. A tool ToolSearch
//! loaded therefore stays off the list until the history is rewritten
//! anyway; until then the model calls it through ToolSearch, which every
//! API format takes (only one has a way of its own to add tools later).
//! Everywhere else (permissions, hooks, the transcript, what is shown) such
//! a call is a call of the tool itself: it is unwrapped as it arrives and
//! wrapped again when the history is sent.

use crate::mcp::McpManager;
use crate::provider::{Block, Message};
use serde_json::{json, Value};
use std::collections::HashSet;

const CARRIER: &str = "ToolSearch";

/// Tools that come with something begun in mid-session (a mission, an
/// organization), not with the session.
pub const LATE: [&str; 2] = ["Talk", "Board"];

impl super::Agent {
    /// It came after the server had read the list, and so is not in it yet.
    /// The tools of a tool server that came are part of the live state
    /// (`abilities::news`); the others are told of below.
    pub(super) fn waits_off_the_list(&self, name: &str) -> bool {
        (McpManager::is_mcp_tool(name) || LATE.contains(&name) && self.state.loaded_tools.lock().unwrap().contains(name))
            && self.late_listed.as_ref().is_some_and(|listed| !listed.contains(name))
            && self.may_use(CARRIER)
    }

    /// Before each request: a tool that has just come is told of where the
    /// history ends, instead of at the top of the prompt.
    pub(super) fn meet_late_tools(&mut self, tx: &Option<super::UnboundedSender<super::AgentEvent>>) {
        let offered: Vec<_> = self.definitions(false).into_iter().filter(|def| LATE.contains(&def.name.as_str()) || McpManager::is_mcp_tool(&def.name)).collect();
        let Some(listed) = &self.late_listed else {
            self.late_listed = Some(offered.into_iter().map(|def| def.name).collect());
            return;
        };
        if !self.may_use(CARRIER) {
            return;
        }
        let new: Vec<_> = offered.into_iter().filter(|def| !McpManager::is_mcp_tool(&def.name) && !listed.contains(&def.name) && self.state.loaded_tools.lock().unwrap().insert(def.name.clone())).collect();
        if !new.is_empty() {
            let names: Vec<&str> = new.iter().map(|def| def.name.as_str()).collect();
            let mut text = format!("You now have {}. Call it as {CARRIER} {{\"tool\": NAME, \"input\": {{…}}}}.", names.join(" and "));
            for def in &new {
                text.push_str(&format!("\n\n## {}\n{}\nInput schema:\n{}", def.name, def.description, def.input_schema));
            }
            self.push_harness_message(tx, text);
        }
    }
}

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
