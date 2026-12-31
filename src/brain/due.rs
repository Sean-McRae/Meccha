//! When the agent hears of the brain without asking for it. A model in the
//! middle of its work does not stop to write down what it learned; that a
//! part of the work is over, or that the work has grown, is seen from
//! outside; so is that it learned something and tried it. It is said with the result of the call that shows it, so it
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
/// Something was learned when so much was opened outside, and so much was
/// done after it.
pub(super) const OPENED: usize = 3;
pub(super) const TRIED: usize = 5;

#[derive(Default)]
pub struct Due {
    calls: usize,
    /// Something was put down since the last part was over.
    put: bool,
    /// It was told that its work has grown.
    told: bool,
    /// Since something was kept: what was opened outside, what was done after
    /// it, and how often that was said.
    opened: usize,
    tried: usize,
    said: u32,
    over: HashSet<String>,
}

/// Whether a call opened something out in the world.
fn opens(name: &str, input: &Value) -> bool {
    static AWAY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"https?://([\w-]+\.)+[a-z]{2,}").unwrap());
    match name {
        "WebSearch" | "LookUp" | "DepSource" => true,
        "WebFetch" | "Browser" | "Watch" | "Bash" => AWAY.is_match(&input.to_string()),
        _ => false,
    }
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
        "FieldNotes" => input["action"] == "record",
        "Write" | "Edit" | "MultiEdit" => input["file_path"].as_str().is_some_and(|p| p.ends_with("SKILL.md")),
        _ => false,
    };
    due.put |= written;
    if written {
        (due.opened, due.tried, due.said) = (0, 0, 0);
    } else if opens(name, input) {
        due.opened += 1;
    } else if due.opened >= OPENED && matches!(name, "Bash" | "Watch" | "Compare" | "Computer" | "Browser") {
        due.tried += 1;
    }
    // At the end is too late: a run can be cut off, and what was learned in it
    // is gone. Where nothing held yet it is asked again after twice as much.
    if due.tried >= TRIED << due.said.min(8) {
        due.said += 1;
        due.told = true;
        return Some(format!("\n(You learned from outside and tried things since, and nothing of it is kept: it is lost when this work is broken off. Put down now what your own try has shown to hold, and what did not: a way of working as a skill ({}), a finding with its source in the brain (Memory action=brain). Better it later as you learn more. Does nothing hold yet, go on.)", crate::skill_record::PLACE));
    }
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
