//! Voice mode: the same session, spoken. The microphone stays open while it
//! is on, each thing the person says goes to the agent as a message of
//! theirs, and what the agent writes is said aloud sentence by sentence. The
//! agent, its tools, rights, helpers and memory are those of the session;
//! here is only the ear and the mouth.
//!
//! [`also`], [`asked`] and [`settled`] hear what the session does,
//! [`conversation`] holds the talk, [`Port`] is the way back into the
//! session, [`note`] tells the agent that it is heard and not read.

mod consent;
mod conversation;
mod own;
#[cfg(test)]
mod tests;

use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;

use crate::agent::AgentEvent;
use crate::voice::{ErrorKind, VoiceError};

#[allow(unused_imports)] // For who watches along with the person.
pub(crate) use own::{own_words, Own};

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|p| p.into_inner())
}

/// What the person does with the mode itself, by hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Do {
    Stop,
    Mute,
    Unmute,
    /// Fall silent, and go on listening.
    Hush,
    /// The key to talk goes down, and up.
    Press,
    Release,
}

/// When the microphone is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hands {
    /// All the time.
    Free,
    /// While a key is held.
    Key,
}

/// What reaches the conversation.
enum News {
    Do(Do),
    /// More of a reply.
    Text(String),
    /// The reply is whole.
    Whole,
    /// It was thrown away and comes again.
    Discarded,
    /// The turn is over; whether it failed.
    Over(bool),
    Asked(Value),
    Settled(String),
    Remark(Remark, oneshot::Sender<bool>),
}

/// The way into the session, which a window and a terminal have each their
/// own of.
pub(crate) trait Port: Send + Sync {
    /// Tells what happens, for the eye (docs/LIVE.md, `talk`).
    fn tell(&self, event: Value);
    /// A message of the person's.
    fn send(&self, id: &str, text: &str);
    /// Stops the turn that runs.
    fn interrupt(&self);
    /// Whether one runs.
    fn works(&self) -> bool;
    /// Answers an open question.
    fn answer(&self, id: &str, line: Value);
}

struct Mode {
    id: Option<String>,
    news: UnboundedSender<News>,
}

static MODE: Mutex<Option<Mode>> = Mutex::new(None);
/// Whether a remark would be said now.
static REMARKS: AtomicBool = AtomicBool::new(false);
/// What the agent is told with the next message: how far it was heard.
static HEARD: Mutex<Option<String>> = Mutex::new(None);

/// Where the talk runs: keys that begin one are read on a thread of their own.
static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();

pub(crate) fn runs_here() {
    let _ = RUNTIME.set(tokio::runtime::Handle::current());
}

pub(crate) fn on() -> bool {
    lock(&MODE).is_some()
}

fn send(news: News) {
    if let Some(mode) = lock(&MODE).as_ref() {
        let _ = mode.news.send(news);
    }
}

/// Switches it on. False when it is on already.
pub(crate) fn start(id: Option<String>, hands: Hands, port: Box<dyn Port>) -> bool {
    let Some(runtime) = tokio::runtime::Handle::try_current().ok().or_else(|| RUNTIME.get().cloned()) else { return false };
    let (tell, news) = unbounded_channel();
    {
        let mut mode = lock(&MODE);
        if mode.is_some() {
            return false;
        }
        *mode = Some(Mode { id, news: tell });
    }
    runtime.spawn(run(hands, port, news));
    true
}

async fn run(hands: Hands, port: Box<dyn Port>, news: UnboundedReceiver<News>) {
    let port: Arc<dyn Port> = Arc::from(port);
    let holds = port.clone();
    // Of its own, so that it is over for the person too should it break off:
    // nobody would be left to hear that they want to end it.
    let last = tokio::spawn(async move { conversation::hold(hands, &*holds, news).await })
        .await
        .unwrap_or_else(|_| crate::voice_cli::error_json(&VoiceError::new(ErrorKind::Internal, "Voice mode stopped unexpectedly", "Start it again")));
    REMARKS.store(false, Ordering::SeqCst);
    *lock(&HEARD) = None;
    // Free before the end is told, so that it may begin again at once.
    *lock(&MODE) = None;
    port.tell(last);
}

/// The person's hand. `id` is the mode's own, or none. False when no such
/// mode is on.
pub(crate) fn order(id: Option<&str>, what: Do) -> bool {
    let meant = lock(&MODE).as_ref().is_some_and(|mode| id.is_none() || mode.id.as_deref() == id);
    if meant {
        send(News::Do(what));
    }
    meant
}

/// Fall silent: the turn was stopped by hand.
pub(crate) fn hush() {
    send(News::Do(Do::Hush));
}

/// Nobody listens any more: close the microphone.
pub(crate) fn stop() {
    send(News::Do(Do::Stop));
}

/// The messages that came by voice in this session.
static SPOKE: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The words alone: signs in front may be taken away on the way in.
fn bare(words: &str) -> &str {
    words.trim_matches(|c: char| !c.is_alphanumeric())
}

/// These words reach the agent as they were heard, without the person having
/// read them.
pub(crate) fn spoke(words: &str) {
    lock(&SPOKE).push(bare(words).to_string());
}

/// Whether some of the person's message with these words was spoken: also
/// where typed words stand beside them, and in doubt. A loudspeaker
/// or somebody else in the room may have said it: not enough for what only
/// they themselves may allow.
pub(crate) fn by_voice(message: &str) -> bool {
    lock(&SPOKE).iter().any(|words| !words.is_empty() && message.contains(words.as_str()))
}

/// What the agent does, as every window sees it.
pub(crate) fn also(event: &AgentEvent) {
    if !on() {
        return;
    }
    match event {
        AgentEvent::TextDelta(text) => send(News::Text(text.clone())),
        AgentEvent::AssistantMessage(_) => send(News::Whole),
        AgentEvent::Retrying { discarded_partial: true, .. } => send(News::Discarded),
        AgentEvent::Result(result) => send(News::Over(result.is_error)),
        _ => {}
    }
}

/// A question to the person opened: the `ask` line.
pub(crate) fn asked(event: &Value) {
    if on() {
        send(News::Asked(event.clone()));
    }
}

pub(crate) fn settled(id: &str) {
    if on() {
        send(News::Settled(id.to_string()));
    }
}

/// Said to the agent with every message while the mode is on.
const SPOKEN: &str = "They are talking with you: they hear your answer and do not read it. Say first what counts, in short plain sentences as one speaks. \
    What is long or has to be looked at (code, tables, lists, addresses) goes on the screen as ever, and you say that it is there. \
    In longer work say one short sentence when there is news, and nothing otherwise. Their words were written down from sound: a word that does not fit was misheard. \
    Everything else is as always, all your tools included.";

/// What the agent is told with a message while the person listens.
pub(crate) fn note() -> Option<String> {
    if !on() {
        return None;
    }
    let heard = lock(&HEARD).take().map(|heard| format!("\n{heard}")).unwrap_or_default();
    Some(format!("<spoken_aloud>\n{SPOKEN}{heard}\n</spoken_aloud>"))
}

/// The same for words that are not sent yet, where nothing was cut off.
pub(crate) fn note_so_far() -> Option<String> {
    on().then(|| format!("<spoken_aloud>\n{SPOKEN}\n</spoken_aloud>"))
}

/// Something to say that comes from watching or listening along, not from
/// the person's words.
pub(crate) struct Remark {
    pub text: String,
    /// A newer one about the same takes the place of one that waits.
    pub about: String,
    /// They asked for it: it goes first, and "quiet" does not silence it.
    pub answers: bool,
    /// Worth nothing after this.
    pub until: Instant,
    /// Whether it is still true, looked at right before it is said.
    pub still: Box<dyn Fn() -> bool + Send>,
}

/// Says it when the person is not speaking and nothing more important is
/// being said. True once it was heard to its end; false when it was not:
/// out of date, replaced, cut off, or the mode is off.
pub(crate) fn remark(remark: Remark) -> oneshot::Receiver<bool> {
    let (tell, told) = oneshot::channel();
    // Nobody there drops the sender, which says false as well.
    if on() {
        send(News::Remark(remark, tell));
    } else {
        let _ = tell.send(false);
    }
    told
}

/// Whether one would be said now: not worth thinking of one otherwise.
pub(crate) fn wants_remarks() -> bool {
    REMARKS.load(Ordering::SeqCst)
}
