//! What is typed while the agent works, also put in precise terms
//! (`crate::polish`), at no delay.
//!
//! The message itself goes in at the next step exactly as typed. Its
//! rewording starts the moment it is sent, beside the work: when it is there
//! by then it goes along, when it comes later it joins before a later model
//! call of the same turn, and when the turn is over first nobody needs it.
//! Nothing ever waits for it.
//!
//! A server that holds one prompt at a time would have to give up the
//! agent's to write a rewording, which costs more than it helps. There the
//! agent does the reading itself ([`READ_IT`]).

use super::*;
use crate::polish::{self, PolishKind, PolishOutcome};

/// Goes with a loosely worded message when nothing else reads it first.
const READ_IT: &str = "<reading>\nSettle first, in the precise terms of this work, what the user wants changed by this and what stays as it is; then act on that.\n</reading>";

struct Reading {
    typed: String,
    /// The message it is about went in already.
    delivered: bool,
    outcome: Arc<std::sync::Mutex<Option<PolishOutcome>>>,
    task: tokio::task::AbortHandle,
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The rewordings of this turn, shared with the composer's thread.
#[derive(Default)]
pub(super) struct Readings {
    open: std::sync::Mutex<Vec<Reading>>,
    /// The newest part of the conversation, which says what "it" is.
    recent: std::sync::Mutex<Vec<Message>>,
}

impl Readings {
    fn begin(&self, runtime: &Arc<Runtime>, model: &str, on: &tokio::runtime::Handle, typed: &str, delivered: bool) {
        let outcome: Arc<std::sync::Mutex<Option<PolishOutcome>>> = Default::default();
        let (runtime, model, text, slot) = (runtime.clone(), model.to_string(), typed.to_string(), outcome.clone());
        let recent = self.recent.lock().unwrap().clone();
        let task = on.spawn(async move {
            let done = polish::polish_message(&runtime, &model, PolishKind::Steer, &text, &recent).await;
            *slot.lock().unwrap() = Some(done);
        });
        self.open.lock().unwrap().push(Reading { typed: typed.to_string(), delivered, outcome, task: task.abort_handle() });
    }
}

/// While it lives, what is sent under the running turn is read at once.
pub(super) struct Listening(Arc<Readings>, bool);

impl Drop for Listening {
    fn drop(&mut self) {
        if self.1 {
            crate::input::on_steer(None);
        }
        self.0.open.lock().unwrap().clear();
    }
}

impl Agent {
    /// Whether to reword `typed`, and whether that can run beside the work.
    fn reading_wanted(&self, typed: &str) -> bool {
        polish::settings(&self.runtime.app_config).mode != polish::PolishMode::Off && polish::skip_reason(typed, PolishKind::Steer).is_none()
    }

    pub(super) fn listen_for_steers(&self) -> Listening {
        let here = self.depth == 0 && self.interactive && polish::beside_the_work(&self.runtime, &self.model);
        if here {
            let (readings, runtime, model, on) = (self.readings.clone(), self.runtime.clone(), self.model.clone(), tokio::runtime::Handle::current());
            crate::input::on_steer(Some(Box::new(move |typed| {
                if crate::mission::quick_request(typed).is_none() && polish::skip_reason(typed, PolishKind::Steer).is_none() {
                    readings.begin(&runtime, &model, &on, typed.trim(), false);
                }
            })));
        }
        Listening(self.readings.clone(), here)
    }

    #[cfg(test)]
    pub(super) fn reading_begins(&self, typed: &str) {
        self.readings.begin(&self.runtime, &self.model, &tokio::runtime::Handle::current(), typed, false);
    }

    #[cfg(test)]
    pub(super) fn reading_is_ready(&self) -> bool {
        self.readings.open.lock().unwrap().iter().all(|r| r.outcome.lock().unwrap().is_some())
    }

    /// Before a model call: rewordings that came after their message join
    /// now, and the next one is read against the conversation as it stands.
    pub(super) fn join_readings(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) {
        let mut late = Vec::new();
        self.readings.open.lock().unwrap().retain(|r| {
            let done = if r.delivered { r.outcome.lock().unwrap().take() } else { None };
            match done {
                Some(outcome) => {
                    late.extend(outcome.polished().map(str::to_string));
                    false
                }
                None => true,
            }
        });
        for words in late {
            self.emit_tx(tx, AgentEvent::Notice(format!("{}{words}", polish::POLISHED_NOTICE)));
            self.push_harness_message(tx, polish::reading_block(&words));
        }
        if polish::settings(&self.runtime.app_config).mode != polish::PolishMode::Off {
            *self.readings.recent.lock().unwrap() = polish::recent_of(&self.messages);
        }
    }

    /// The same for the message a turn begins with, where nothing reworded it.
    pub(super) fn reads_itself(&self, typed: &str) -> Option<String> {
        let loose = self.with_person() && polish::settings(&self.runtime.app_config).mode != polish::PolishMode::Off && polish::skip_reason(typed, PolishKind::Prompt).is_none();
        (loose && polish::left_to_the_agent(&self.runtime, &self.model)).then(|| READ_IT.to_string())
    }

    /// What goes along with `typed` as it is delivered: its rewording when it
    /// is there. One that is not follows when it is ready.
    pub(super) fn reading_of(&self, typed: &str) -> Option<(String, Option<String>)> {
        if !self.reading_wanted(typed) {
            return None;
        }
        {
            let mut open = self.readings.open.lock().unwrap();
            if let Some(at) = open.iter().position(|r| !r.delivered && r.typed == typed) {
                let done = open[at].outcome.lock().unwrap().take();
                return match done {
                    Some(outcome) => {
                        open.remove(at);
                        outcome.polished().map(|words| (polish::reading_block(words), Some(words.to_string())))
                    }
                    None => {
                        open[at].delivered = true;
                        None
                    }
                };
            }
        }
        if !polish::beside_the_work(&self.runtime, &self.model) {
            return Some((READ_IT.to_string(), None));
        }
        self.readings.begin(&self.runtime, &self.model, &tokio::runtime::Handle::current(), typed, true);
        None
    }
}
