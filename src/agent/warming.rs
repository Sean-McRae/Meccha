//! What every request of a session begins with is long: the tools, the
//! instructions, and later the conversation. A server that has read it goes
//! on from there. On the person's own machine, which reads it before every
//! first word, it is read while they still type: when a session opens, and
//! after anything else this session asked that machine in between. Other
//! programs come first: it waits until none is served and stops when one
//! waits. Where the server does not tell that, it is read once, as the person
//! begins to type. After others nothing is read again: a server that keeps
//! what it has read (llama.cpp does, `--cache-ram`) takes it back by itself,
//! and on one that does not it would cost them theirs. A service is paid for
//! each reading and is never asked for this.

use super::*;

/// Stands where the person's message will.
const NOT_YET: &str = "(The person is still typing.)";

/// Until dropped, the server is kept ready for the next message.
pub(crate) struct Warming(tokio::task::JoinHandle<()>);

impl Drop for Warming {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Agent {
    /// The person has the prompt before them. `None` where there is nothing
    /// to gain by it.
    pub(crate) fn keep_warm(&self) -> Option<Warming> {
        if !self.with_person() || !swarm::is_local_endpoint(&self.runtime.provider.config.base_url) {
            return None;
        }
        let mut own = self.hands(None, None);
        own.messages = self.messages.clone();
        own.live = self.live.clone();
        own.system_prompt = self.system_prompt.clone();
        own.output_schema = self.output_schema.clone();
        own.opening = self.opening.clone();
        let mut typing = Some(crate::presence::typing());
        Some(Warming(tokio::spawn(async move {
            if let Some(opening) = &own.opening {
                opening.answered().await;
            }
            own.settle();
            let provider = &own.runtime.provider;
            if provider.at_once(&own.model) {
                return;
            }
            loop {
                provider.reach.cold().await;
                let read = async {
                    if !provider.tells_of_others().await {
                        match typing.take() {
                            Some(typing) => typing.await,
                            None => std::future::pending().await,
                        }
                    }
                    loop {
                        provider.left_alone().await;
                        tokio::select! {
                            _ = own.read_ahead() => return,
                            _ = provider.others_wait() => {}
                        }
                    }
                };
                tokio::select! {
                    _ = read => {}
                    _ = provider.reach.needed() => return,
                }
            }
        })))
    }

    /// Have the next request read as far as it is known. It ends with the
    /// first sign of an answer, which nobody needs.
    async fn read_ahead(&self) {
        let (tx, mut begun) = unbounded_channel();
        let on_delta = move |delta: Delta| {
            if !matches!(delta, Delta::Reading(..)) {
                let _ = tx.send(());
            }
        };
        let mut request = self.build_request();
        request.messages.push(Message::user_text(NOT_YET));
        let effort = self.runtime.provider.models.resolve(&self.model).profile.effort.step(false);
        let options = crate::models::CallOptions { effort, goes_on: true, ..crate::models::CallOptions::lane(crate::models::Lane::SideShared) };
        tokio::select! {
            _ = self.runtime.provider.stream_with_options(&request, options, &on_delta, &|_| {}) => {}
            _ = begun.recv() => {}
        }
    }
}
