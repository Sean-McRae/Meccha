//! Who speaks is known to have finished only a moment after the last word:
//! it may have been a halt in the middle of a thought. The answer to the
//! words so far is begun in that moment and shown to nobody. When the person
//! goes on it is thrown away. When they had finished and the turn would ask
//! the model word for word the same, this is the answer, and has a start.
//!
//! Nothing is done on the strength of it: its calls run when the turn takes
//! it up, under the same questions as any other. It takes a free place at the
//! server only ([`swarm::order::Need::Ahead`]), and a service that is paid
//! for each reading is never asked for it.

use super::*;
use crate::first_look;
use crate::polish::{self, PolishKind};

/// An answer that was begun before its message was sent.
pub(crate) struct Thought {
    request: ChatRequest,
    early: Early,
}

/// Not in a released program yet: on an ordinary computer the words were
/// there no sooner than the end was certain, so nothing was gained.
fn is_on() -> bool {
    cfg!(debug_assertions) && std::env::var_os("MECCHA_THINK_AHEAD").is_some()
}

impl Agent {
    /// This agent as it stands at the prompt, to ask the model beside it.
    pub(super) fn beside(&self) -> Agent {
        let mut own = self.hands(None, None);
        own.messages = self.messages.clone();
        own.live = self.live.clone();
        own.system_prompt = self.system_prompt.clone();
        own.output_schema = self.output_schema.clone();
        own.opening = self.opening.clone();
        own
    }

    /// Answers what is being said for as long as nobody has sent it. `over`
    /// says when somebody has.
    pub(super) async fn think_ahead(&self, over: impl Fn() -> bool) {
        // A hook may change what is asked.
        if !is_on() || self.runtime.hooks.has("UserPromptSubmit") {
            return;
        }
        let mut says = crate::presence::says_what();
        loop {
            let words = says.borrow_and_update().clone();
            let thought = match words {
                Some(words) => self.thought_of(&words).await,
                None => None,
            };
            if over() {
                return;
            }
            let before = std::mem::replace(&mut *self.state.thought.lock().unwrap(), thought);
            if before.is_some() {
                crate::pace::mark("thought in vain");
            }
            if says.changed().await.is_err() || over() {
                return;
            }
        }
    }

    /// The answer to `words`, begun. None where the turn would ask for more
    /// than is known now: then there is nothing to gain.
    async fn thought_of(&self, words: &str) -> Option<Thought> {
        if self.messages.is_empty() || words.starts_with(['/', '!', '<']) || self.rewords(words) {
            return None;
        }
        let mut own = self.beside();
        own.asked_at = Some(std::time::Instant::now());
        let mut message = Message::from_person(words, words);
        message.content.extend(own.said_along(crate::voice_mode::note_so_far()));
        message.content.extend(own.reads_itself(words).map(|text| Block::Text { text }));
        if first_look::enabled(&own.runtime.app_config) {
            message.content.extend(first_look::handed(&own.tool_context(), words).await.map(|text| Block::Text { text }));
            if !own.runtime.provider.at_once(&own.model) && first_look::asks_something(words) && own.looks_itself() {
                message.content.push(Block::Text { text: first_look::DECIDE.into() });
            }
        }
        let request = own.request_with(&message)?;
        crate::pace::mark("thinks ahead");
        let early = own.answer_to(&request, swarm::order::Need::Ahead, std::future::ready(()));
        Some(Thought { request, early })
    }

    /// Whether another model words it anew before it is sent.
    fn rewords(&self, words: &str) -> bool {
        polish::settings(&self.runtime.app_config).mode != polish::PolishMode::Off
            && polish::skip_reason(words, PolishKind::Prompt).is_none()
            && !polish::left_to_the_agent(&self.runtime, &self.model)
    }

    /// The answer to `request` that was begun ahead, if there is one.
    pub(super) fn thought_ahead(&self, request: &ChatRequest) -> Option<Early> {
        crate::presence::says(None);
        let thought = self.state.thought.lock().unwrap().take()?;
        let order = swarm::order::at(&self.runtime.provider.config.base_url);
        let holds = thought.request.same_as(request) && thought.early.is_wanted(&order);
        crate::pace::mark(if holds { "thought ahead" } else { "thought in vain" });
        holds.then_some(thought.early)
    }
}
