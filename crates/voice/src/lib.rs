//! Voice: microphone capture and live speech-to-text, everything below the
//! screen. The interface (`/voice`, transcript, waveform) uses only what
//! this file and [`script`] export; the contract is in docs/design/voice.md,
//! "Voice engine".
//!
//! ```text
//! let voice = Voice::new();
//! match voice.readiness() { Ready | NeedsModel(offer) | Unavailable(error) }
//! voice.warm_up();                         // load the model early, no microphone
//! let mut session = voice.start(Listen::default());
//! while let Some(event) = session.next().await { … }   // ends after Final, Cancelled or Failed
//! session.levels(60);                      // any time, at the frame rate of the screen
//! session.stop();                          // or cancel(); dropping it cancels
//! ```
//!
//! [`Voice::scripted`] gives the same types with no microphone and no model.

mod alignment;
pub mod aloud;
pub mod capture;
mod condition;
mod download;
mod engine;
pub mod env;
pub mod error;
pub mod features;
pub mod live;
pub mod model;
pub mod play;
pub mod recognizer;
pub mod script;
mod server;
pub mod settings;
pub mod sound;
pub mod talk;
pub mod vad;
pub mod vocabulary;

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;

pub use download::client as web_client;
pub use engine::Detector;
pub use error::{ErrorKind, VoiceError};

/// Levels per second in [`Session::levels`]: one per 20 ms of sound.
pub const LEVELS_PER_SECOND: usize = 50;

/// Where a session is. States only move forward, except that `Listening`
/// and `Speech` alternate as the person talks and pauses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// The microphone is opening. Nothing said now is recorded yet.
    Preparing,
    /// The microphone is open and everything is kept, whether or not the
    /// model has finished loading.
    Listening,
    /// Speech is being heard right now.
    Speech,
    /// The microphone is closed; the last pass over the recording runs.
    Finishing,
}

/// What a session reports. The last event is always one of `Final`,
/// `Cancelled` or `Failed`; after it [`Session::next`] returns `None`.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    State(State),
    /// The whole live text so far (not a difference).
    Text(LiveText),
    /// The microphone's condition: something to tell the person, or `None`
    /// once it is over.
    Notice(Option<Notice>),
    /// With [`Listen::goes_on`]: a halt, and these words are all that was said
    /// before it. Whether it is the end is not known yet: [`Event::Said`]
    /// follows, or more of the text.
    SoFar(String),
    /// With [`Listen::goes_on`]: one thing was said to its end, and when the
    /// person began with it. Listening goes on, and the live text begins anew.
    Said(Transcript, std::time::Instant),
    /// With [`Listen::own`]: somebody seems to speak while Meccha does, or
    /// spoke already when it began. It has to be silent. [`Event::Said`]
    /// follows, with nothing in it where nobody spoke. When they began.
    CutsIn(std::time::Instant),
    /// From now on nothing that is heard counts, for something sounds here;
    /// `None`: it counts again.
    Deaf(Option<Deafened>),
    Final(Transcript),
    Cancelled,
    Failed(Failure),
}

/// Why nothing that is heard counts, with [`Listen::own`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deafened {
    pub why: talk::own_voice::Covered,
    /// The person was in the middle of something. It is thrown away: half a
    /// request may be the opposite of it.
    pub cut: bool,
}

/// Live text. Show `settled` followed by `changing`; spaces are included.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveText {
    /// Only ever grows while listening.
    pub settled: String,
    /// The newest words, which may still be replaced.
    pub changing: String,
}

impl LiveText {
    pub fn text(&self) -> String {
        format!("{}{}", self.settled, self.changing)
    }
}

/// The finished text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transcript {
    /// Exactly what was recognized; empty when nothing was said.
    pub text: String,
    /// The words of `text` in order, spaces and punctuation included: joined
    /// together they are exactly `text`.
    pub words: Vec<Word>,
    /// How much sound was recorded.
    pub recorded: Duration,
    pub beside: Beside,
}

/// Whether this computer played something while the person spoke. Words that
/// came from a loudspeaker of its own are known by that.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Beside {
    #[default]
    Unknown,
    Silent,
    Sounds,
}

impl Beside {
    /// Of two moments the one that says less for the person.
    fn and(self, other: Beside) -> Beside {
        match (self, other) {
            (Beside::Sounds, _) | (_, Beside::Sounds) => Beside::Sounds,
            (Beside::Silent, Beside::Silent) => Beside::Silent,
            _ => Beside::Unknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    /// 0 to 1: how sure the model was; `None` when it cannot say (a server).
    pub confidence: Option<f32>,
}

/// A session that ended without a final text. Nothing recognized is lost:
/// `text` holds what the live view had.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub error: VoiceError,
    pub text: String,
}

/// Something about the microphone the person should know while speaking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    /// One line: what is wrong and what to do.
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    /// Muted in the system, or the device sends only digital silence.
    Silent,
    TooQuiet,
    /// So loud that the sound is cut off.
    Clipping,
    /// The microphone went away and another one took over.
    MicrophoneChanged,
    /// Sound was lost between the microphone and Meccha.
    SoundLost,
    /// What the computer plays is not known, and is heard as speech.
    LoudspeakerUnknown,
    /// The speech model is not in memory yet; what is said meanwhile is kept.
    Loading,
}

/// One 20 ms slice of sound for the waveform.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Level {
    /// 0 (silence) to 1 (full scale) on a loudness scale, so ordinary
    /// speech fills most of the range.
    pub height: f32,
    pub speech: bool,
    pub clipped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Microphone {
    /// Pass this to [`Listen::microphone`] or save it in the settings.
    pub id: String,
    /// The name to show.
    pub name: String,
    pub is_default: bool,
    pub muted: bool,
}

/// Whether voice can start, answered without opening the microphone.
#[derive(Clone, Debug, PartialEq)]
pub enum Readiness {
    Ready,
    /// Show the offer, and call [`Voice::download`] only if the person agrees.
    NeedsModel(ModelOffer),
    Unavailable(VoiceError),
}

/// What downloading would fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelOffer {
    pub name: String,
    /// Whose model it is, and the licence.
    pub credit: String,
    pub bytes: u64,
    /// Already here from an interrupted download.
    pub done: u64,
    /// The host it comes from.
    pub host: String,
    /// Where it is kept.
    pub folder: std::path::PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DownloadEvent {
    Progress { done: u64, total: u64 },
    /// All bytes are here; comparing them with the pinned checksum.
    Checking,
    Done,
    /// What was fetched is kept, and the next download goes on from there.
    Failed(VoiceError),
}

/// How to listen, for one session.
#[derive(Clone, Debug, Default)]
pub struct Listen {
    /// A [`Microphone::id`]; `None` uses the settings, else the system default.
    pub microphone: Option<String>,
    /// A language code (`en`, `de`, …); `None` uses the settings, else detects it.
    pub language: Option<String>,
    /// Names and terms the person may say (project names, identifiers,
    /// commands). They help only where the sound already fits them.
    pub vocabulary: Vec<String>,
    /// Finish by itself after this much silence following speech. `None`
    /// listens until [`Session::stop`].
    pub stop_after_silence: Option<Duration>,
    /// A conversation: after each thing said comes [`Event::Said`], and the
    /// microphone stays open. Given the words so far, this says how long a
    /// silence means that they are finished ([`talk::turn::pause`]).
    pub goes_on: Option<fn(&str) -> Duration>,
    /// Opens what this computer plays. While it plays, nothing the microphone
    /// hears counts.
    pub played: Option<capture::echo::Played>,
    /// Meccha's own voice, where it speaks while this listens: it is told
    /// apart from the person, and until that works, the same.
    pub own: Option<Arc<talk::own_voice::OwnVoice>>,
    /// Where it is kept how that voice sounds in this room: numbers of the
    /// loudspeaker and the walls, nothing that was said.
    pub room: Option<std::path::PathBuf>,
}

/// What it takes to write down a sound that comes from no microphone (what
/// the computer plays): is this speech, and which words. See [`live::Dictation`].
pub struct Scribe {
    pub detector: Detector,
    pub listener: Box<dyn live::Listener>,
}

/// The voice engine, real or scripted. Cheap to clone.
#[derive(Clone)]
pub struct Voice {
    backend: Arc<dyn Backend>,
}

/// What an engine does; [`script::Script`] is the fake one.
pub(crate) trait Backend: Send + Sync {
    fn readiness(&self) -> Readiness;
    fn warm_up(&self) {}
    fn microphones(&self) -> Result<Vec<Microphone>, VoiceError>;
    fn scribe(&self, _language: Option<String>) -> Result<Scribe, Readiness> {
        Err(self.readiness())
    }
    /// Runs on its own thread until done, or until `progress` says stop.
    fn download(&self, progress: &mut dyn FnMut(DownloadEvent) -> bool);
    /// Runs on its own thread for the whole session.
    fn listen(&self, options: Listen, out: &Output);
}

impl Voice {
    /// The engine for this machine. A debug build plays the text in
    /// `MECCHA_VOICE_SCRIPT` instead when that is set, so the interface can
    /// be tried by hand without a microphone; released builds ignore it, or
    /// a project's settings could put words in the person's mouth.
    pub fn new() -> Voice {
        #[cfg(debug_assertions)]
        if let Ok(text) = std::env::var("MECCHA_VOICE_SCRIPT") {
            return Voice::scripted(script::Script::saying(&text));
        }
        Voice { backend: Arc::new(engine::Engine(engine::Local::new())) }
    }

    /// The fake engine: plays `script` with no microphone and no model.
    pub fn scripted(script: script::Script) -> Voice {
        Voice { backend: Arc::new(script) }
    }

    pub fn readiness(&self) -> Readiness {
        self.backend.readiness()
    }

    /// Loads the model in the background so the first text comes sooner.
    /// Never opens the microphone; harmless to call again.
    pub fn warm_up(&self) {
        let backend = self.backend.clone();
        spawn("voice-warm-up", move || backend.warm_up());
    }

    /// Writes down any sound with the model on this machine; may take seconds
    /// the first time. Opens no microphone and downloads nothing: without the
    /// model it says so. A language it does not know is detected instead.
    pub fn scribe(&self, language: Option<String>) -> Result<Scribe, Readiness> {
        self.backend.scribe(language)
    }

    /// The microphones to choose from. Asks the sound server, records nothing.
    pub async fn microphones(&self) -> Result<Vec<Microphone>, VoiceError> {
        let backend = self.backend.clone();
        tokio::task::spawn_blocking(move || backend.microphones())
            .await
            .unwrap_or_else(|_| Err(VoiceError::new(ErrorKind::Internal, "Listing the microphones failed", "Try again")))
    }

    /// Fetches the model. Call it only after the person agreed to the
    /// offer. Dropping the result stops it; the bytes so far are kept.
    pub fn download(&self) -> Download {
        let backend = self.backend.clone();
        Download::of(move |progress| backend.download(progress))
    }

    /// Opens the microphone and starts. Returns at once; problems arrive as
    /// [`Event::Failed`].
    pub fn start(&self, options: Listen) -> Session {
        let (tx, events) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared::default());
        let backend = self.backend.clone();
        let out = Output { events: tx, shared: shared.clone() };
        spawn("voice", move || {
            // A panic must still end the session with an event, and unwinding
            // closes the microphone.
            let run = std::panic::AssertUnwindSafe(|| backend.listen(options, &out));
            if std::panic::catch_unwind(run).is_err() {
                out.fail(VoiceError::new(ErrorKind::Internal, "Voice stopped unexpectedly", "Start it again"), String::new());
            }
        });
        Session { events, shared, ended: false }
    }
}

impl Default for Voice {
    fn default() -> Voice {
        Voice::new()
    }
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) {
    // Thread creation fails only when the machine is out of threads or
    // memory; the dropped channel then ends the session or download.
    let _ = std::thread::Builder::new().name(name.into()).spawn(run);
}

/// A running download.
pub struct Download {
    events: mpsc::UnboundedReceiver<DownloadEvent>,
}

impl Download {
    /// `fetch` runs on a thread of its own, until it is done or told to stop.
    fn of(fetch: impl FnOnce(&mut dyn FnMut(DownloadEvent) -> bool) + Send + 'static) -> Download {
        let (tx, events) = mpsc::unbounded_channel();
        spawn("voice-download", move || fetch(&mut |event| tx.send(event).is_ok()));
        Download { events }
    }

    /// The next step; `None` after `Done` or `Failed`.
    pub async fn next(&mut self) -> Option<DownloadEvent> {
        self.events.recv().await
    }
}

/// A running voice session. The microphone is open only while this exists
/// and before `Finishing`; dropping it cancels.
pub struct Session {
    events: mpsc::UnboundedReceiver<Event>,
    shared: Arc<Shared>,
    /// The last event was given out.
    ended: bool,
}

impl Session {
    /// The next event. Cancel-safe, so it can sit in a `select!`.
    pub async fn next(&mut self) -> Option<Event> {
        if self.ended {
            return None;
        }
        let event = self.events.recv().await;
        self.given(event)
    }

    /// An event that is already there, without waiting.
    pub fn try_next(&mut self) -> Option<Event> {
        let event = self.events.try_recv().ok().filter(|_| !self.ended);
        self.given(event)
    }

    fn given(&mut self, event: Option<Event>) -> Option<Event> {
        // A text that was on its way when the person cancelled is not wanted.
        let cancelled = self.shared.asked.load(Ordering::SeqCst) == CANCEL;
        let event = event.map(|e| if cancelled && matches!(e, Event::Final(_)) { Event::Cancelled } else { e });
        self.ended |= matches!(event, Some(Event::Final(_) | Event::Cancelled | Event::Failed(_)));
        event
    }

    /// Ends the recording and asks for the final text.
    pub fn stop(&self) {
        self.shared.ask(STOP);
    }

    /// Ends the recording and throws everything away.
    pub fn cancel(&self) {
        self.shared.ask(CANCEL);
    }

    /// The newest `count` levels, oldest first; fewer at the start.
    pub fn levels(&self, count: usize) -> Vec<Level> {
        let levels = self.shared.levels.lock().unwrap_or_else(|e| e.into_inner());
        let from = levels.kept.len().saturating_sub(count);
        levels.kept.iter().skip(from).copied().collect()
    }

    /// How many levels there have been since the start: divide by
    /// [`LEVELS_PER_SECOND`] for the time recorded, and use the change since
    /// the last frame to scroll smoothly.
    pub fn level_count(&self) -> usize {
        self.shared.levels.lock().unwrap_or_else(|e| e.into_inner()).total
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
    }
}

const STOP: u8 = 1;
const CANCEL: u8 = 2;
/// Levels kept for the screen: 20 seconds.
const KEPT_LEVELS: usize = 20 * LEVELS_PER_SECOND;

#[derive(Default)]
struct Levels {
    kept: std::collections::VecDeque<Level>,
    total: usize,
}

/// What the session handle and its thread share.
#[derive(Default)]
pub(crate) struct Shared {
    asked: AtomicU8,
    lock: Mutex<()>,
    changed: Condvar,
    levels: Mutex<Levels>,
}

impl Shared {
    fn ask(&self, what: u8) {
        self.asked.fetch_max(what, Ordering::SeqCst);
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.changed.notify_all();
    }
}

/// The engine's end of a session.
pub(crate) struct Output {
    events: mpsc::UnboundedSender<Event>,
    shared: Arc<Shared>,
}

impl Output {
    pub fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }

    pub fn fail(&self, error: VoiceError, text: String) {
        self.send(Event::Failed(Failure { error, text }));
    }

    pub fn level(&self, level: Level) {
        let mut levels = self.shared.levels.lock().unwrap_or_else(|e| e.into_inner());
        if levels.kept.len() == KEPT_LEVELS {
            levels.kept.pop_front();
        }
        levels.kept.push_back(level);
        levels.total += 1;
    }

    /// Closes the microphone, as if the person had asked for the end.
    pub fn stop(&self) {
        self.shared.ask(STOP);
    }

    /// Stop was asked for (or cancel).
    pub fn stopped(&self) -> bool {
        self.shared.asked.load(Ordering::SeqCst) >= STOP
    }

    pub fn cancelled(&self) -> bool {
        self.shared.asked.load(Ordering::SeqCst) == CANCEL
    }

    /// Waits up to `time`, or until stop or cancel is asked for beyond what
    /// had been asked already.
    pub fn wait(&self, time: Duration) {
        let before = self.shared.asked.load(Ordering::SeqCst);
        let guard = self.shared.lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self
            .shared
            .changed
            .wait_timeout_while(guard, time, |_| self.shared.asked.load(Ordering::SeqCst) == before);
    }
}

#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod tests;
