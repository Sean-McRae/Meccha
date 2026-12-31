//! Restart policy (no model involved). A crashed agent restarts from its
//! journal (warm). If it crashes again within the window it restarts from
//! its brief alone (cold): a fresh context throws away whatever confused it.
//! A third crash within the window ends the quick restarts: a subagent's
//! parent gets it as the tool result; a mission root pauses, longer each
//! time, and starts again from its brief (the human is told once).

use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

/// Crashes are counted over this window (one hour).
pub const DEFAULT_WINDOW_SECS: u64 = 3600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// From the journal and saved session.
    Warm,
    /// From the brief alone, in a fresh context.
    Cold,
    /// No more quick restarts; report up.
    Escalate,
}

/// Decide after a crash. `crashes` holds the crash times (Unix seconds),
/// including the one that just happened.
pub fn decide(crashes: &[i64], now: i64, window_secs: u64) -> Restart {
    let recent = crashes.iter().filter(|t| now - **t <= window_secs as i64).count();
    match recent {
        0 | 1 => Restart::Warm,
        2 => Restart::Cold,
        _ => Restart::Escalate,
    }
}

/// Keep only the crashes still inside the window. A crash recorded "in the
/// future" means the wall clock was set back since: it happened at most
/// now, so it counts from now (otherwise it would count for as long as the
/// jump, possibly forever, escalating every later crash).
pub fn prune(crashes: &mut Vec<i64>, now: i64, window_secs: u64) {
    for t in crashes.iter_mut() {
        if *t > now {
            *t = now;
        }
    }
    crashes.retain(|t| now - *t <= window_secs as i64);
}

static SUBAGENT_CRASHES: Mutex<Option<HashMap<String, Vec<i64>>>> = Mutex::new(None);

fn crash_key(ctx: &ToolContext, input: &Value) -> String {
    let desc = input.get("description").and_then(Value::as_str).unwrap_or("");
    let kind = input.get("subagent_type").and_then(Value::as_str).unwrap_or("");
    format!("{}|{kind}|{desc}", ctx.session_id)
}

/// The subagent record a crashed run left behind (to resume it warm).
fn crashed_child(ctx: &ToolContext, input: &Value) -> Option<String> {
    let desc = input.get("description").and_then(Value::as_str).unwrap_or("delegated task");
    ctx.state
        .subagents
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|r| r.parent_id == ctx.session_id && r.description == desc && r.status != "completed")
        .map(|r| r.id.clone())
}

/// Run a subagent under the restart policy (daemon only; elsewhere the
/// Agent tool runs as before). A panic or failure of the child is a crash.
pub fn run_subagent_supervised<'a>(ctx: &'a ToolContext, input: &'a Value, window_secs: u64) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_subagent_supervised_unboxed(ctx, input, window_secs))
}

async fn run_subagent_supervised_unboxed(ctx: &ToolContext, input: &Value, window_secs: u64) -> ToolOutcome {
    let mut input = input.clone();
    loop {
        let outcome = run_once(ctx, &input).await;
        let error = match outcome {
            Ok(text) => return ToolOutcome::ok(text),
            Err(err) => err,
        };
        // In memory only: a clock that cannot jump.
        let now = super::mono_secs();
        let key = crash_key(ctx, &input);
        let crashes = {
            let mut guard = SUBAGENT_CRASHES.lock().unwrap_or_else(|p| p.into_inner());
            let list = guard.get_or_insert_with(HashMap::new).entry(key).or_default();
            list.push(now);
            prune(list, now, window_secs);
            list.clone()
        };
        match decide(&crashes, now, window_secs) {
            Restart::Warm => match crashed_child(ctx, &input) {
                Some(id) => {
                    input = serde_json::json!({"resume": id, "prompt": "You crashed and were restarted from your saved transcript. Check the state of anything you were doing, then finish the task.", "description": input.get("description").cloned().unwrap_or(Value::Null), "subagent_type": input.get("subagent_type").cloned().unwrap_or(Value::Null)});
                }
                // Nothing to resume from: the crash came before it started.
                None => return ToolOutcome::err(format!("Subagent failed: {error}")),
            },
            Restart::Cold => {
                if let Some(object) = input.as_object_mut() {
                    object.remove("resume");
                }
            }
            Restart::Escalate => {
                return ToolOutcome::err(format!(
                    "Subagent crashed {} times within {} and was not restarted again (escalated to you). Last error: {error}. Decide how to proceed: do the work yourself, split it differently, or record it as blocked.",
                    crashes.len(),
                    crate::theme::format_duration(window_secs * 1000)
                ))
            }
        }
    }
}

/// One run, with a panic turned into an error. The child runs on its own
/// task so a panic cannot take the parent down; dropping this future (the
/// parent was interrupted) aborts it.
async fn run_once(ctx: &ToolContext, input: &Value) -> Result<String, String> {
    struct AbortOnDrop(tokio::task::AbortHandle);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let ctx = ctx.clone();
    let input = input.clone();
    let handle = tokio::spawn(async move { crate::agent::run_subagent_boxed(&ctx, &input).await.map_err(|e| format!("{e:#}")) });
    let _guard = AbortOnDrop(handle.abort_handle());
    match handle.await {
        Ok(result) => result,
        Err(join) if join.is_panic() => Err("the subagent panicked".to_string()),
        Err(_) => Err("the subagent was cancelled".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_then_cold_then_escalate_within_the_window() {
        let w = 3600;
        assert_eq!(decide(&[100], 100, w), Restart::Warm);
        assert_eq!(decide(&[100, 200], 200, w), Restart::Cold);
        assert_eq!(decide(&[100, 200, 300], 300, w), Restart::Escalate);
        // Old crashes fall out of the window.
        assert_eq!(decide(&[100, 200, 5000], 5000, w), Restart::Warm);
        assert_eq!(decide(&[100, 4000, 5000], 5000, w), Restart::Cold);
        let mut list = vec![100, 4000, 5000];
        prune(&mut list, 5000, w);
        assert_eq!(list, vec![4000, 5000]);
    }
}
