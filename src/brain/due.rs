//! When the agent hears of the brain without asking for it. A model in the
//! middle of its work does not stop to write down what it learned; that a
//! part of the work is over, or that the work has grown, is seen from
//! outside. It is said with the result of the call that shows it, so it
//! costs no request, and never in small work.
//!
//! What an entry not in view has to do with a call is told by
//! [`crate::in_view::touched`]; a summing up begins a brain by itself
//! ([`super::facts::take_notes`]).

use crate::tools::ToolContext;
use serde_json::Value;
use std::collections::HashSet;

/// Work with so many calls has grown.
pub(super) const GROWN: usize = 40;

#[derive(Default)]
pub struct Due {
    calls: usize,
    /// Something was put down since the last part was over.
    put: bool,
    /// It was told that its work has grown.
    told: bool,
    over: HashSet<String>,
}

/// The steps a call says are over.
fn over(ctx: &ToolContext, name: &str, input: &Value) -> Vec<String> {
    match name {
        "TodoWrite" => input["todos"].as_array().into_iter().flatten().filter(|t| t["status"] == "completed").filter_map(|t| t["content"].as_str()).map(str::to_string).collect(),
        "TaskUpdate" if input["status"] == "completed" => {
            let tasks = ctx.state.tasks.lock().unwrap();
            tasks.iter().find(|t| t["id"] == input["taskId"]).and_then(|t| t["subject"].as_str()).map(str::to_string).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

/// After a call went well. `mended`: a command that had failed went through.
pub fn after(ctx: &ToolContext, name: &str, input: &Value, mended: bool) -> Option<String> {
    if ctx.depth > 0 {
        return None;
    }
    let steps = over(ctx, name, input);
    let mut due = ctx.state.brain_due.lock().unwrap();
    due.calls += 1;
    let written = match name {
        // One that only begins or opens a brain has put nothing down.
        "Memory" => match input["action"].as_str() {
            Some("brain") => ["text", "id", "entries", "links"].iter().any(|k| !input[*k].is_null()),
            action => matches!(action, Some("question" | "dead_end" | "decide")),
        },
        "GoalUpdate" => input["facts"].as_array().is_some_and(|f| !f.is_empty()),
        _ => false,
    };
    due.put |= written;
    let new: Vec<String> = steps.into_iter().filter(|s| due.over.insert(s.clone())).collect();
    let open = ctx.state.brain.path().is_some();
    if !open {
        if due.told || due.calls < GROWN || new.is_empty() && !mended {
            return None;
        }
        due.told = true;
        return Some(format!("\n(This work has grown: {} calls. What it found stands only in this conversation. Is more to come, begin a brain for it now, with Memory action=brain, name and goal, and put down what holds, what did not work and what is open. Is it nearly done, go on.)", due.calls));
    }
    let last = new.last()?;
    if std::mem::take(&mut due.put) {
        return None;
    }
    let links = if super::flat() { "" } else { ", with what it rests on" };
    Some(format!("\n(“{}” is over, and the brain has nothing of it. Put down what later work has to know{links}: what holds, what did not work and why, and which entry it refutes (Memory action=brain). Is there nothing, go on.)", crate::memory::entries::short(last, 100)))
}
