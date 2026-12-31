//! What the user can do to one running subagent from its session view:
//! steer it (messages delivered before its next model call, like the main
//! composer's mid-turn steering), stop it, and keep a draft per agent so
//! switching between views never loses typing.
//!
//! The subagent's own loop drains its queue (`Agent::inject_steered_messages`
//! at depth > 0) and `run_subagent_inner` races its turn against the stop
//! signal. Everything here is keyed by the subagent id.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[derive(Default)]
struct Control {
    steers: VecDeque<String>,
    stopped: bool,
    /// Draft in the agent's composer: (text, cursor byte index).
    draft: (String, usize),
    steer_notify: Arc<Notify>,
    stop_notify: Arc<Notify>,
}

static CONTROLS: Mutex<Option<HashMap<String, Control>>> = Mutex::new(None);

fn with<R>(id: &str, f: impl FnOnce(&mut Control) -> R) -> R {
    let mut guard = CONTROLS.lock().unwrap_or_else(|p| p.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    f(map.entry(id.to_string()).or_default())
}

fn peek<R>(id: &str, f: impl FnOnce(Option<&Control>) -> R) -> R {
    let guard = CONTROLS.lock().unwrap_or_else(|p| p.into_inner());
    f(guard.as_ref().and_then(|map| map.get(id)))
}

/// A subagent (re)starts: forget an earlier run's stop request.
pub fn begin(id: &str) {
    with(id, |c| c.stopped = false);
}

/// Queue a message for the agent; it reaches the model before its next call.
pub fn steer(id: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let notify = with(id, |c| {
        c.steers.push_back(text.to_string());
        c.steer_notify.clone()
    });
    // Several may wait: the loop, and the call whose hands are to hold.
    notify.notify_waiters();
}

/// Told of every message for `id`.
pub(crate) fn steers(id: &str) -> Arc<Notify> {
    with(id, |c| c.steer_notify.clone())
}

/// Take every queued message, oldest first.
pub fn drain_steers(id: &str) -> Vec<String> {
    with(id, |c| c.steers.drain(..).collect())
}

/// Messages queued but not yet delivered, oldest first.
pub fn queued(id: &str) -> Vec<String> {
    peek(id, |c| c.map(|c| c.steers.iter().cloned().collect()).unwrap_or_default())
}

/// Take the newest queued message back (↑ on an empty composer).
pub fn take_last(id: &str) -> Option<String> {
    with(id, |c| c.steers.pop_back())
}

/// Resolve once a message is queued for `id`.
pub async fn wait_steer(id: &str) {
    loop {
        let notify = with(id, |c| c.steer_notify.clone());
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !queued(id).is_empty() {
            return;
        }
        notified.await;
        if !queued(id).is_empty() {
            return;
        }
    }
}

/// Ask the agent to stop. Its turn is dropped at once: running tools are
/// cancelled (Bash commands' process groups are stopped) and nested agents
/// go with it. Returns false when it was already asked.
pub fn stop(id: &str) -> bool {
    let (first, notify) = with(id, |c| {
        let first = !c.stopped;
        c.stopped = true;
        (first, c.stop_notify.clone())
    });
    notify.notify_waiters();
    notify.notify_one();
    first
}

pub fn is_stopped(id: &str) -> bool {
    peek(id, |c| c.map(|c| c.stopped).unwrap_or(false))
}

/// Resolve once the agent is asked to stop.
pub async fn wait_stop(id: &str) {
    loop {
        let notify = with(id, |c| c.stop_notify.clone());
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if is_stopped(id) {
            return;
        }
        notified.await;
        if is_stopped(id) {
            return;
        }
    }
}

/// The draft typed in the agent's view: (text, cursor).
pub fn draft(id: &str) -> (String, usize) {
    peek(id, |c| c.map(|c| c.draft.clone()).unwrap_or_default())
}

pub fn set_draft(id: &str, text: &str, cursor: usize) {
    with(id, |c| c.draft = (text.to_string(), cursor.min(text.len())));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steers_queue_and_drain_in_order() {
        let id = "test-steer-queue";
        steer(id, " first ");
        steer(id, "   ");
        steer(id, "second");
        assert_eq!(queued(id), vec!["first", "second"]);
        assert_eq!(take_last(id).as_deref(), Some("second"));
        assert_eq!(drain_steers(id), vec!["first"]);
        assert!(queued(id).is_empty());
    }

    #[test]
    fn stop_is_sticky_until_the_agent_restarts() {
        let id = "test-stop";
        assert!(!is_stopped(id));
        assert!(stop(id));
        assert!(!stop(id));
        assert!(is_stopped(id));
        begin(id);
        assert!(!is_stopped(id));
    }

    #[tokio::test]
    async fn waiters_wake_on_steer_and_stop() {
        let id = "test-wake";
        let waiter = tokio::spawn(async move { wait_steer(id).await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        steer(id, "hello");
        tokio::time::timeout(std::time::Duration::from_secs(30), waiter).await.unwrap().unwrap();
        let stopper = tokio::spawn(async move { wait_stop(id).await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        stop(id);
        tokio::time::timeout(std::time::Duration::from_secs(30), stopper).await.unwrap().unwrap();
    }

    #[test]
    fn drafts_are_kept_per_agent() {
        set_draft("test-draft-a", "hello", 99);
        assert_eq!(draft("test-draft-a"), ("hello".to_string(), 5));
        assert_eq!(draft("test-draft-b"), (String::new(), 0));
    }
}
