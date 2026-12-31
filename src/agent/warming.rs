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
pub(crate) struct Warming {
    task: tokio::task::JoinHandle<()>,
    now: Arc<std::sync::Mutex<Now>>,
}

#[derive(Default)]
struct Now {
    reading: bool,
    /// Nobody waits at the prompt any more.
    over: bool,
}

impl Drop for Warming {
    fn drop(&mut self) {
        let mut now = self.now.lock().unwrap();
        now.over = true;
        // What is being read is what the message begins with: its request
        // waits for that (`Reach::read_out`).
        if !now.reading {
            self.task.abort();
        }
    }
}

impl Agent {
    /// The person has the prompt before them. `None` where there is nothing
    /// to gain by it, and where reading has a price.
    pub(crate) fn keep_warm(&self) -> Option<Warming> {
        let config = &self.runtime.provider.config;
        if !self.with_person() || !swarm::is_local_endpoint(&config.base_url) || config.pricing.as_ref().is_some_and(|p| p.configured()) {
            return None;
        }
        let mut own = self.hands(None, None);
        own.messages = self.messages.clone();
        own.live = self.live.clone();
        own.system_prompt = self.system_prompt.clone();
        own.output_schema = self.output_schema.clone();
        own.opening = self.opening.clone();
        let now = Arc::new(std::sync::Mutex::new(Now::default()));
        let shared = now.clone();
        let task = tokio::spawn(async move {
            if let Some(opening) = &own.opening {
                opening.answered().await;
            }
            own.settle();
            let provider = &own.runtime.provider;
            if provider.at_once(&own.model) {
                return;
            }
            let mut typed = false;
            loop {
                provider.reach.cold().await;
                let read = async {
                    if !provider.tells_of_others().await {
                        if std::mem::replace(&mut typed, true) {
                            std::future::pending::<()>().await;
                        }
                        crate::presence::typing().await;
                    }
                    loop {
                        provider.left_alone().await;
                        {
                            let mut now = shared.lock().unwrap();
                            if now.over {
                                return;
                            }
                            now.reading = true;
                        }
                        let ahead = provider.reach.reads_ahead();
                        let done = tokio::select! {
                            _ = own.read_ahead() => true,
                            _ = provider.others_wait() => false,
                        };
                        drop(ahead);
                        let mut now = shared.lock().unwrap();
                        now.reading = false;
                        if done || now.over {
                            return;
                        }
                    }
                };
                tokio::select! {
                    _ = read => {}
                    _ = provider.reach.needed() => return,
                }
                if shared.lock().unwrap().over {
                    return;
                }
            }
        });
        Some(Warming { task, now })
    }

    /// Have the next request read as far as it is known. It ends when that is
    /// said to be read or with the first sign of an answer, which nobody
    /// needs, or of trouble: a message may be waiting for it.
    async fn read_ahead(&self) {
        let (tx, mut over) = unbounded_channel();
        let trouble = tx.clone();
        let on_delta = move |delta: Delta| {
            if !matches!(delta, Delta::Reading(read, of) if read < of) {
                let _ = tx.send(());
            }
        };
        let on_retry = move |_: crate::provider::RetryStatus| {
            let _ = trouble.send(());
        };
        let mut request = self.build_request();
        request.messages.push(Message::user_text(NOT_YET));
        let effort = self.runtime.provider.models.resolve(&self.model).profile.effort.step(false);
        let options = crate::models::CallOptions { effort, goes_on: true, ..crate::models::CallOptions::lane(crate::models::Lane::SideShared) };
        tokio::select! {
            _ = self.runtime.provider.stream_with_options(&request, options, &on_delta, &on_retry) => {}
            _ = over.recv() => {}
        }
    }
}
