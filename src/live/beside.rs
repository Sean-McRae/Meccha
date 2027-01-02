//! Commands that only look are answered while a turn runs. The agent itself
//! is busy then, so they run on a copy of it that has no conversation: what
//! they tell of that is what the turn told last ([`told`]).

use super::state::Seen;
use super::{lock, Running, RUNNING};
use crate::agent::Agent;
use crate::filling::Filling;
use std::cell::RefCell;
use std::sync::Arc;

/// A command that runs beside the turn, on the thread that runs it.
struct Beside {
    running: Running,
    filling: Filling,
    messages: usize,
}

thread_local! {
    static BESIDE: RefCell<Option<Beside>> = const { RefCell::new(None) };
}

/// The command whose output is printed here.
pub(super) fn running_id() -> Option<String> {
    let beside = BESIDE.with_borrow(|beside| beside.as_ref().map(|beside| beside.running.id.clone()));
    beside.unwrap_or_else(|| lock(&RUNNING).as_ref().and_then(|running| running.id.clone()))
}

/// The command that runs here did not do what was asked.
pub(super) fn failed() {
    let beside = BESIDE.with_borrow_mut(|beside| beside.as_mut().map(|beside| beside.running.ok = false).is_some());
    if !beside {
        if let Some(running) = lock(&RUNNING).as_mut() {
            running.ok = false;
        }
    }
}

/// What fills the context and how many messages it has, where the agent at
/// hand is only the copy.
pub(crate) fn told() -> Option<(Filling, usize)> {
    BESIDE.with_borrow(|beside| beside.as_ref().map(|beside| (beside.filling.clone(), beside.messages)))
}

/// Whether this command changes nothing and needs no more of the
/// conversation than [`told`] knows.
fn only_looks(command: &str, args: &str) -> bool {
    let first = args.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    // What is done to memory by hand changes files, each under its own guard,
    // and the open chat takes it over before its next turn: nobody waits
    // hours for a long turn to have something forgotten.
    let by_hand = ["graph", "brain", "add", "forget", "reach", "move", "change", "link", "unlink", "join", "apart", "keep", "undo", "clear"];
    if command == "memory" && by_hand.contains(&first.as_str()) {
        return true;
    }
    match command {
        // Everybody has the same list of abilities, whoever reads it anew.
        "" | "?" | "help" | "diff" | "subagents" | "reload" => true,
        "status" | "context" | "cost" | "doctor" | "todos" | "agents" | "mcp" | "hooks" | "sessions" | "workflow" => true,
        "model" | "permissions" | "browser" | "notify" | "polish" | "appearance" | "swarm" | "plugins" | "catchup" | "skills" => first.is_empty(),
        "config" => first != "set",
        "digest" => matches!(first.as_str(), "" | "all"),
        "tasks" => matches!(first.as_str(), "" | "list"),
        "memory" => matches!(first.as_str(), "" | "index" | "view" | "open" | "registers" | "search" | "inbox" | "credit" | "read"),
        "mission" => matches!(first.as_str(), "" | "status" | "show" | "held" | "config" | "settings" | "help"),
        "org" => matches!(first.as_str(), "" | "status" | "board" | "journal"),
        "inbox" => matches!(first.as_str(), "" | "history" | "all" | "who"),
        "security" => matches!(first.as_str(), "" | "secrets" | "audit"),
        "voice" => first == "settings",
        _ => false,
    }
}

/// Answer `line` now, if it only looks. Otherwise false: it waits its turn.
pub(super) fn answer(id: &Option<String>, line: &str) -> bool {
    if !crate::input::names_command(line) {
        return false;
    }
    let Some(seen) = super::state::seen() else { return false };
    let raw = line.trim_start_matches('/');
    let (name, args) = raw.split_once(char::is_whitespace).unwrap_or((raw, ""));
    // A command or a skill of the person's own may do anything.
    let loaded = seen.ctx.runtime.now();
    let own = |name: &str| loaded.commands.contains_key(name) || loaded.skills.contains_key(name);
    if own(&name.to_ascii_lowercase()) || !only_looks(&crate::interactive::complete::canonical_command(name), args) {
        return false;
    }
    let (id, line, runtime) = (id.clone(), line.to_string(), tokio::runtime::Handle::current());
    // As much room as a turn's own commands have.
    let thread = std::thread::Builder::new().name("live-beside".into()).stack_size(16 * 1024 * 1024);
    thread.spawn(move || {
        let running = Running { id: id.clone(), ok: true };
        BESIDE.set(Some(Beside { running, filling: seen.filling.clone(), messages: seen.messages }));
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.block_on(async {
                let mut agent = copy(&seen);
                crate::interactive::look_up(&mut agent, &line).await;
            })
        }));
        let ok = BESIDE.take().is_some_and(|beside| beside.running.ok) && ended.is_ok();
        if let Some(id) = id {
            super::command_done(&id, ok);
        }
    }).is_ok()
}

/// The agent as far as a command that looks needs it.
fn copy(seen: &Seen) -> Agent {
    let ctx = &seen.ctx;
    Agent::build(
        ctx.runtime.clone(),
        Arc::clone(&ctx.permissions),
        Arc::clone(&ctx.state),
        seen.session.clone(),
        ctx.session_id.clone(),
        ctx.session_dir.clone(),
        Vec::new(),
        ctx.prompter.clone(),
        true,
        0,
        0,
        seen.system_prompt.clone(),
        seen.model.clone(),
        seen.allowed_tools.clone(),
        seen.disallowed_tools.clone(),
    )
}

#[cfg(test)]
mod tests {
    use super::only_looks;

    #[test]
    fn what_changes_something_waits_for_the_turn() {
        for (command, args) in [("status", ""), ("help", "mission"), ("tasks", ""), ("memory", "search port"), ("memory", "graph all"), ("memory", "forget 1a2b"), ("memory", "clear now notes here"), ("mission", "status"), ("config", "voice"), ("inbox", "who")] {
            assert!(only_looks(command, args), "/{command} {args}");
        }
        for (command, args) in [
            ("tasks", "stop bg_1"), ("memory", "sort"), ("memory", "accept all"), ("memory", "consolidate"), ("mission", "ship it"), ("mission", "clear"), ("mission", "approve H1"),
            ("config", "set motion off"), ("permissions", "bypassPermissions"), ("model", "other"), ("inbox", "settle H1 approve"), ("security", "trust"), ("browser", "forget"),
            ("plugins", "add x"), ("swarm", "bench"), ("polish", "plain"), ("rewind", ""), ("undo", ""), ("clear", ""), ("compact", ""), ("review", ""), ("copy", ""), ("exit", ""), ("rules", ""),
        ] {
            assert!(!only_looks(command, args), "/{command} {args}");
        }
    }
}
