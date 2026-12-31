//! The questions that are open. Each has an id of its own, and only an
//! `answer` line with that id answers it: not a message, not a text a model
//! or a tool wrote, not time that passes, and not the end of the input. The
//! person's switch to full autonomy closes it unanswered ([`End::Freed`]).

use super::{closed, lock};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How a question ended.
#[derive(Clone, Debug)]
pub(crate) enum End {
    /// The whole `answer` line.
    Answered(Value),
    /// Nobody is there.
    Away,
    /// The person switched on full autonomy: nothing waits for them now. No
    /// yes: a permission is judged again, a question is the agent's.
    Freed,
    /// What asked was stopped.
    Stopped,
}

/// How many questions are open.
pub(super) fn count() -> usize {
    lock(&OPEN).len()
}

/// Whether one of them puts this question of a mission.
pub(super) fn asks(question: &str) -> bool {
    !question.is_empty() && lock(&OPEN).iter().any(|open| open.questions.iter().any(|asked| asked.contains(question)))
}

type Fits = Box<dyn Fn(&Value) -> bool + Send + Sync>;

struct Open {
    id: String,
    /// A helper asks: stopping the turn is not about it. One that belongs to
    /// the turn ends with it.
    helper: bool,
    questions: Vec<String>,
    /// As it was put last.
    event: Mutex<Value>,
    fits: Fits,
    end: Mutex<Option<End>>,
    ended: Condvar,
    told: tokio::sync::Notify,
}

static OPEN: Mutex<Vec<Arc<Open>>> = Mutex::new(Vec::new());
static COUNT: AtomicU64 = AtomicU64::new(0);

/// How often is looked whether anybody is there.
const LOOK: Duration = Duration::from_millis(100);

/// One open question; it closes when this is dropped.
pub(crate) struct Ask(Arc<Open>);

impl Ask {
    /// Put `event` (an `ask` without its type and id) to the person. `fits`
    /// says whether a line answers it at all.
    pub(crate) fn open(mut event: Value, helper: bool, fits: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Ask {
        let id = format!("a{}", COUNT.fetch_add(1, Ordering::SeqCst) + 1);
        let questions = event["questions"].as_array().into_iter().flatten().filter_map(|q| q["question"].as_str().map(str::to_string)).collect();
        event["type"] = json!("ask");
        event["id"] = json!(id);
        let open = Arc::new(Open { id, helper, questions, event: Mutex::new(event.clone()), fits: Box::new(fits), end: Mutex::new(None), ended: Condvar::new(), told: tokio::sync::Notify::new() });
        // Open before it is said: an answer cannot come too early.
        lock(&OPEN).push(open.clone());
        crate::voice_mode::asked(&event);
        super::emit(event);
        if closed() || (!helper && crate::input::active_session().is_some_and(|session| session.is_interrupted())) {
            close(&open, End::Stopped);
        }
        Ask(open)
    }

    /// Put it again under its id, with `key` as it is now. False when it is
    /// closed: then nothing is said, for it would come up once more.
    pub(crate) fn say_again(&self, key: &str, now: Value) -> bool {
        let mut event = lock(&self.0.event);
        event[key] = now;
        // Held until it is said, so that its end is told after it.
        let all = lock(&OPEN);
        let open = all.iter().any(|open| Arc::ptr_eq(open, &self.0));
        if open {
            super::emit(event.clone());
        }
        open
    }

    /// Wait on this thread. `ends`: how it ends without an answer, once it does.
    pub(crate) fn wait(&self, ends: Option<&dyn Fn() -> Option<End>>) -> End {
        let wait = || {
            let mut end = lock(&self.0.end);
            loop {
                if let Some(end) = end.as_ref() {
                    return end.clone();
                }
                end = self.0.ended.wait_timeout(end, LOOK).unwrap_or_else(|p| p.into_inner()).0;
                if let Some(so) = ends.filter(|_| end.is_none()).and_then(|ends| ends()) {
                    drop(end);
                    close(&self.0, so);
                    end = lock(&self.0.end);
                }
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(_) => tokio::task::block_in_place(wait),
            Err(_) => wait(),
        }
    }

    /// The same without holding up anything else.
    pub(crate) async fn answered(&self, ends: Option<&(dyn Fn() -> Option<End> + Send + Sync)>) -> End {
        loop {
            if let Some(end) = lock(&self.0.end).as_ref() {
                return end.clone();
            }
            // One permit is kept, so an answer between the two is not missed.
            let _ = tokio::time::timeout(LOOK, self.0.told.notified()).await;
            let open = lock(&self.0.end).is_none();
            if let Some(so) = ends.filter(|_| open).and_then(|ends| ends()) {
                close(&self.0, so);
            }
        }
    }
}

impl Drop for Ask {
    fn drop(&mut self) {
        close(&self.0, End::Stopped);
    }
}

/// End an open question. The first end counts.
fn close(open: &Arc<Open>, end: End) -> bool {
    {
        let mut all = lock(&OPEN);
        let Some(at) = all.iter().position(|other| Arc::ptr_eq(other, open)) else { return false };
        all.remove(at);
    }
    let why = match &end {
        End::Answered(_) => "answered",
        End::Away => "away",
        End::Freed => "autonomy",
        End::Stopped => "stopped",
    };
    super::emit(json!({"type": "ask_closed", "id": open.id, "why": why}));
    crate::voice_mode::settled(&open.id);
    *lock(&open.end) = Some(end);
    open.ended.notify_all();
    open.told.notify_one();
    true
}

/// An `answer` line. One for a question that is not open changes nothing;
/// one that says nothing the question can use leaves it open.
pub(crate) fn answer(id: &str, line: &Value) {
    let open = lock(&OPEN).iter().find(|open| open.id == id).cloned();
    let Some(open) = open else { return };
    if (open.fits)(line) {
        close(&open, End::Answered(line.clone()));
    } else {
        super::notice("That answer fits none of the choices; the question is still open");
    }
}

/// The turn was stopped, or the command that asks.
pub(crate) fn stop_the_turns() {
    stop(|open| !open.helper);
}

pub(crate) fn stop_all() {
    stop(|_| true);
}

fn stop(which: impl Fn(&Open) -> bool) {
    let these: Vec<Arc<Open>> = lock(&OPEN).iter().filter(|open| which(open)).cloned().collect();
    for open in these {
        close(&open, End::Stopped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(helper: bool) -> Ask {
        Ask::open(json!({"kind": "permission"}), helper, |line| line["choice"] == "allow")
    }

    /// The questions of one process are one list: these run one at a time.
    static ALONE: Mutex<()> = Mutex::new(());

    #[test]
    fn only_a_fitting_answer_to_its_own_id_answers() {
        let _alone = lock(&ALONE);
        let (one, two) = (asked(false), asked(true));
        answer("a0", &json!({"choice": "allow"}));
        answer("", &json!({"choice": "allow"}));
        answer(&one.0.id, &json!({"choice": "sure"}));
        assert!(lock(&one.0.end).is_none() && lock(&two.0.end).is_none());
        answer(&two.0.id, &json!({"choice": "allow", "note": "n"}));
        assert!(matches!(two.wait(None), End::Answered(line) if line["note"] == "n"));
        assert!(lock(&one.0.end).is_none());
        // Nobody there is no yes, and what comes later changes nothing.
        assert!(matches!(one.wait(Some(&|| Some(End::Away))), End::Away));
        answer(&one.0.id, &json!({"choice": "allow"}));
        assert!(matches!(one.wait(None), End::Away));
    }

    #[test]
    fn what_is_closed_is_not_put_again() {
        let _alone = lock(&ALONE);
        let one = asked(false);
        assert!(one.say_again("autonomy", json!("runs")));
        let event = lock(&one.0.event).clone();
        assert_eq!((&event["autonomy"], &event["id"]), (&json!("runs"), &json!(one.0.id)));
        answer(&one.0.id, &json!({"choice": "allow"}));
        assert!(!one.say_again("autonomy", json!("waits")));
    }

    #[test]
    fn stopping_the_turn_leaves_the_helpers_questions() {
        let _alone = lock(&ALONE);
        let (main, helper) = (asked(false), asked(true));
        stop_the_turns();
        assert!(matches!(main.wait(None), End::Stopped));
        assert!(lock(&helper.0.end).is_none());
        stop_all();
        assert!(matches!(helper.wait(None), End::Stopped));
    }
}
