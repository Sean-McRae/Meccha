//! A change and the command that shows whether it worked, in one call. The
//! step in between, only to run what was just changed, cost a whole request.
//! The command is a Bash call like any other, with its own permission, hooks
//! and place in the background; only its result comes back with the change's.

use crate::provider::Block;
use serde_json::{json, Value};

pub(crate) const FIELD: &str = "then";
pub(crate) const ABOUT: &str = "A command to run right after the change, when it shows whether it worked; its output comes back with this result.";
/// Stands before what the command showed, in the result of its change.
const SHOWED: &str = "\n\nThe command after it";
/// Ends the id of the command's own call; no model sees it.
const MARK: &str = "_then";

type Call = (String, String, Value);

/// The change whose command `id` is.
pub(crate) fn after(id: &str) -> Option<&str> {
    id.strip_suffix(MARK)
}

/// The calls with the commands as calls of their own, each after its change.
pub(crate) fn apart(calls: &[Call]) -> Vec<Call> {
    let mut out = Vec::with_capacity(calls.len());
    for (at, call) in calls.iter().enumerate() {
        out.push(call.clone());
        let (id, name, input) = call;
        let Some(command) = input[FIELD].as_str().map(str::trim).filter(|c| !c.is_empty() && matches!(name.as_str(), "Write" | "Edit" | "MultiEdit")) else { continue };
        // Asked for both ways: once is enough.
        if calls.get(at + 1).is_some_and(|(_, next, input)| next == "Bash" && input["command"].as_str().map(str::trim) == Some(command)) {
            continue;
        }
        out.push((format!("{id}{MARK}"), "Bash".into(), json!({"command": command, "description": "Show what the change does"})));
    }
    out
}

/// The calls in `blocks`, with the commands as calls of their own.
pub(crate) fn calls(blocks: &[Block]) -> Vec<Call> {
    let calls: Vec<Call> = blocks.iter().filter_map(|b| if let Block::ToolUse { id, name, input } = b { Some((id.clone(), name.clone(), input.clone())) } else { None }).collect();
    apart(&calls)
}

/// Whether `result` of a change that went through says nothing yet of the
/// command after it.
pub(crate) fn open(result: &Block) -> bool {
    matches!(result, Block::ToolResult { content, is_error: false, .. } if !content.contains(SHOWED))
}

/// Add a result; that of a command goes into the one of its change, which is
/// then no more of a success than the command.
pub(crate) fn join(results: &mut Vec<Block>, block: Block) {
    if let Block::ToolResult { tool_use_id, content: output, is_error: failed } = &block {
        let change = after(tool_use_id).and_then(|id| results.iter_mut().find_map(|b| match b {
            Block::ToolResult { tool_use_id, content, is_error } if tool_use_id == id => Some((content, is_error)),
            _ => None,
        }));
        if let Some((content, is_error)) = change {
            let failed = if *failed && !*is_error { " did not go through; the change itself did" } else { "" };
            content.push_str(&format!("{SHOWED}{failed}:\n{output}"));
            *is_error |= !failed.is_empty();
            return;
        }
    }
    results.push(block);
}

pub(crate) fn together(results: Vec<Block>) -> Vec<Block> {
    let mut out = Vec::with_capacity(results.len());
    results.into_iter().for_each(|block| join(&mut out, block));
    out
}
