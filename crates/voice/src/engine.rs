//! The real engine: one session is two threads. One records and must never
//! wait for anything; the other turns the sound into text as fast as the
//! machine allows. Sound queues up between them, so a slow or busy machine
//! delays the text but loses none of it.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::capture::{self, echo::Echo, Heard, Source};
use super::condition::Condition;
use super::error::{ErrorKind, VoiceError};
use super::features::RATE;
use super::live::{Dictation, Listener, Upto};
use super::model::{Error, Request, SpeechModel};
use super::recognizer::Recognizer;
use super::settings::Settings;
use super::sound::{level, OneChannel, Resampler, LEVEL};
use super::talk::apart::Apart;
use super::talk::own_voice::{Covered, Deaf, OwnVoice};
use super::vad::{Memory, SpeechDetector, FRAME};
use super::{download, env, server, Backend, Beside, Deafened, DownloadEvent, Event, Listen, Microphone, Notice, NoticeKind, Output, Readiness, Scribe, State, Transcript, Word};

/// Recording goes on this long after stop: people press the key while the
/// last syllable is still in the air.
const TAIL: Duration = Duration::from_millis(250);
/// Silence that may be the end: what was said so far is told
/// ([`Event::SoFar`]). The last pass over the words begins then as well.
const HALT: Duration = Duration::from_millis(250);
/// The speech model takes longer than this to be there: that is said. From a
/// slow disk the first time takes the better part of a minute.
pub(super) const LOADS: Duration = Duration::from_secs(1);
/// Meccha fell silent for somebody: who says nothing for so long was nobody.
const NOBODY: Duration = Duration::from_millis(800);
/// A key or a cough is no word: the detector has heard one so long ago at
/// most.
const JUST: Duration = Duration::from_millis(250);
/// So often it may be wrong with that before it listens only when it is
/// silent, in this conversation.
const DOUBTS: u32 = 3;
/// What its voice sounds like here is known sooner than this; if not, it
/// says that it does not listen meanwhile.
const LEARNS: Duration = Duration::from_secs(2);
/// Nothing else is played for so long: it is over.
const SILENT: Duration = Duration::from_secs(2);
/// Its own voice is no longer in the room, so whatever is still played then
/// is something else.
const FADED: Duration = Duration::from_millis(800);
/// So many frames of speech are a word; fewer are the first moment of what
/// this computer begins to play.
const WORD: usize = 4;
/// Nobody has spoken for this long: the microphone does not stay open.
const ABANDONED: Duration = Duration::from_secs(300);
/// The model leaves memory after this long without use.
const KEEP_LOADED: Duration = Duration::from_secs(600);
/// The memory the model needs while it works.
const MEMORY: u64 = 1 << 30;

/// Probability of speech in the next [`FRAME`] samples.
pub type Detector = Box<dyn FnMut(&[f32]) -> f32 + Send>;

/// What the engine needs from the outside; tests replace it.
pub trait Parts: Send + Sync {
    fn readiness(&self) -> Readiness;
    fn microphones(&self) -> Result<Vec<Microphone>, VoiceError>;
    /// The microphone the person chose earlier.
    fn preferred(&self) -> Option<String> {
        None
    }
    fn open(&self, microphone: Option<&str>) -> Result<Box<dyn Source>, VoiceError>;
    fn detector(&self) -> Result<Detector, VoiceError>;
    /// May take seconds the first time.
    fn listener(&self, options: &Listen) -> Result<Box<dyn Listener>, VoiceError>;
    /// See [`super::Voice::scribe`].
    fn scribe(&self, _language: Option<String>) -> Result<Scribe, Readiness> {
        Err(self.readiness())
    }
    fn download(&self, progress: &mut dyn FnMut(DownloadEvent) -> bool);
}

pub struct Engine<P>(pub P);

/// Somebody speaks while Meccha does.
#[derive(Clone, Copy)]
struct Theirs {
    since: Instant,
    /// The detector says so as well.
    heard: bool,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn recognition(error: Error) -> VoiceError {
    // A server already said what is wrong and what to do.
    let error = match error.downcast::<VoiceError>() {
        Ok(error) => return *error,
        Err(error) => error,
    };
    VoiceError::new(ErrorKind::Internal, format!("The speech model stopped ({error})"), "Start voice again; if this repeats, run `meccha update`")
}

/// Sound on its way from the recording thread to the recognizing one.
#[derive(Default)]
struct Queue {
    sound: Vec<f32>,
    speech: Vec<bool>,
    /// What was played beside it.
    beside: Vec<Beside>,
    /// Frames of speech in what is not told as said yet.
    voiced: usize,
    /// What was heard before this sound is to be thrown away.
    drops: bool,
    /// When the last of it came.
    at: Option<Instant>,
    /// The speech model is there.
    ready: bool,
    /// The microphone is closed; nothing more will come.
    closed: bool,
    /// Why it closed, when nobody asked for that.
    error: Option<VoiceError>,
    /// The session has its final event.
    finished: bool,
}

/// When the person began and ended what they say now, by the frames of sound
/// since the start: for listening that goes on.
#[derive(Default)]
struct Said {
    frames: usize,
    first: Option<usize>,
    last: usize,
    /// What was played from the first to the last, and since then.
    beside: Option<Beside>,
    since: Option<Beside>,
}

impl Said {
    fn hear(&mut self, speech: &[bool], beside: &[Beside]) {
        for (speech, beside) in speech.iter().zip(beside) {
            if *speech && self.first.is_none() {
                self.first = Some(self.frames);
                (self.beside, self.since) = (None, None);
            }
            self.since = Some(self.since.map_or(*beside, |since| since.and(*beside)));
            if *speech {
                self.last = self.frames;
                self.beside = self.beside.into_iter().chain(self.since.take()).reduce(Beside::and);
            }
            self.frames += 1;
        }
    }

    fn time(frames: usize) -> Duration {
        Duration::from_secs_f64((frames * FRAME) as f64 / RATE as f64)
    }

    /// How long nobody has spoken since they did.
    fn quiet(&self) -> Option<Duration> {
        self.first.map(|_| Said::time(self.frames - 1 - self.last))
    }

    /// It is said: from when to when, where the last frame came at `now`.
    fn over(&mut self, now: Instant) -> Option<(Instant, Instant)> {
        let ago = |frame: usize| now.checked_sub(Said::time(self.frames - frame)).unwrap_or(now);
        self.first.take().map(|first| (ago(first), ago(self.last + 1)))
    }
}

/// Ends the recording thread when recognizing is over, also by a panic.
struct Finish<'a>(&'a Output, &'a Mutex<Queue>);

impl Drop for Finish<'_> {
    fn drop(&mut self) {
        locked(self.1).finished = true;
        self.0.stop();
    }
}

/// Closes the microphone, and returns once it is closed.
fn close(out: &Output, queue: &Mutex<Queue>) {
    out.stop();
    while !locked(queue).closed {
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl<P: Parts> Backend for Engine<P> {
    fn readiness(&self) -> Readiness {
        self.0.readiness()
    }

    fn warm_up(&self) {
        if self.0.readiness() == Readiness::Ready {
            let _ = self.0.listener(&Listen::default());
        }
    }

    fn microphones(&self) -> Result<Vec<Microphone>, VoiceError> {
        self.0.microphones()
    }

    fn scribe(&self, language: Option<String>) -> Result<Scribe, Readiness> {
        self.0.scribe(language)
    }

    fn download(&self, progress: &mut dyn FnMut(DownloadEvent) -> bool) {
        self.0.download(progress);
    }

    fn listen(&self, options: Listen, out: &Output) {
        match self.0.readiness() {
            Readiness::Ready => {}
            Readiness::Unavailable(error) => return out.fail(error, String::new()),
            Readiness::NeedsModel(offer) => {
                let message = format!("{} is not on this machine yet", offer.name);
                return out.fail(VoiceError::new(ErrorKind::ModelMissing, message, "Download it first"), String::new());
            }
        }
        out.send(Event::State(State::Preparing));
        let queue = Mutex::new(Queue::default());
        std::thread::scope(|threads| {
            threads.spawn(|| {
                // Whatever happens here, the other thread must learn that no
                // more sound comes.
                let run = std::panic::AssertUnwindSafe(|| self.record(&options, out, &queue));
                let result = std::panic::catch_unwind(run)
                    .unwrap_or_else(|_| Err(VoiceError::new(ErrorKind::Internal, "Recording stopped unexpectedly", "Start voice again")));
                {
                    let mut queue = locked(&queue);
                    queue.closed = true;
                    queue.error = result.err();
                }
                // Cancelling is answered at once, even while the model is in
                // the middle of something.
                while !out.cancelled() && !locked(&queue).finished {
                    out.wait(Duration::from_millis(20));
                }
                if out.cancelled() {
                    out.send(Event::Cancelled);
                }
            });
            let _finish = Finish(out, &queue);
            self.recognize(&options, out, &queue);
        });
    }
}

impl<P: Parts> Engine<P> {
    /// Records until stop, cancel, long silence, or a microphone that is gone
    /// for good. The microphone is closed when this returns or panics.
    fn record(&self, options: &Listen, out: &Output, queue: &Mutex<Queue>) -> Result<(), VoiceError> {
        let began = Instant::now();
        // Its own voice first fades away, or the first words would be lost.
        while options.own.as_ref().is_some_and(|own| own.is_heard()) && !out.stopped() && !out.cancelled() {
            out.wait(Duration::from_millis(20));
        }
        // The microphone first: what is said while the detector loads waits
        // in the sound system.
        let mut source = self.0.open(options.microphone.clone().or_else(|| self.0.preferred()).as_deref())?;
        let mut detector = self.0.detector()?;
        out.send(Event::State(State::Listening));
        let mut condition = Condition::new(source.name());
        let mut channel = OneChannel::default();
        let mut resampler = Resampler::new(source.rate());
        let mut echo = options.played.map(Echo::new);
        let mut unknown = false;
        // The speech model takes its time, and what the microphone has.
        let (mut loads, mut trouble) = (false, None);
        let mut deaf = Deaf::default();
        // Why the person was told that nothing counts.
        let mut told = None;
        // With a key held it is silent anyway.
        let mut apart = options.own.as_ref().and(options.goes_on).map(|_| Apart::new(source.name(), options.room.clone()));
        let mut theirs: Option<Theirs> = None;
        // When the detector last heard speech, counted or not.
        let mut voice: Option<Instant> = None;
        // When something else than its own voice was played last.
        let mut other: Option<Instant> = None;
        // Half of it is thrown away, and with a key held it is one thing.
        let mut spoilt = false;
        let (mut levels, mut frames): (Vec<f32>, Vec<f32>) = (Vec::new(), Vec::new());
        // Speech starts at once and ends after a moment without it, so the
        // state does not flicker between words.
        let (mut speaking, mut quiet, mut spoken) = (false, Duration::ZERO, false);
        let frame_time = Duration::from_secs_f64(FRAME as f64 / RATE as f64);
        let mut ending: Option<Instant> = None;
        loop {
            if out.cancelled() {
                return Ok(());
            }
            if out.stopped() || (quiet >= ABANDONED && options.goes_on.is_none()) || (spoken && options.stop_after_silence.is_some_and(|limit| quiet >= limit)) {
                let end = *ending.get_or_insert_with(|| Instant::now() + if out.stopped() { TAIL } else { Duration::ZERO });
                if Instant::now() >= end {
                    break;
                }
            }
            let new = match source.read() {
                Ok(Heard::Sound(sound)) => resampler.push(&channel.take(&sound, source.channels())),
                Ok(other) => {
                    condition.happened(&other, Instant::now());
                    Vec::new()
                }
                Err(error) => {
                    // Go on with whatever microphone there is now.
                    let Some(next) = self.reopen(out) else { return Err(error) };
                    source = next;
                    let rest = resampler.finish();
                    resampler = Resampler::new(source.rate());
                    channel = OneChannel::default();
                    if let Some(apart) = &mut apart {
                        apart.moved(source.name());
                    }
                    condition.happened(&Heard::Moved(source.name().to_string()), Instant::now());
                    rest
                }
            };
            if let Some(echo) = &mut echo {
                // Nothing came of its own voice, long after it.
                let silent = |own: &Arc<OwnVoice>| !own.is_near() && own.began().is_some_and(|began| !echo.heard_since(began));
                let why = echo.unknown().or_else(|| options.own.as_ref().is_some_and(silent).then(|| "the system gives only silence; on a Mac, allow Meccha to hear the sound under Privacy & Security".into()));
                if let Some(why) = why.filter(|_| !std::mem::replace(&mut unknown, true)) {
                    let message = format!("I cannot tell what this computer plays, and a film could speak for you: allow things with a click, and use a headset ({why})");
                    out.send(Event::Notice(Some(Notice { kind: NoticeKind::LoudspeakerUnknown, message })));
                }
            }
            // It is known to be silent only where its own voice was heard.
            let hears = |echo: &Echo| options.own.as_ref().is_some_and(|own| own.began().is_some_and(|began| echo.heard_since(began)));
            let beside = match &echo {
                Some(echo) if echo.beside() != Beside::Silent || hears(echo) => echo.beside(),
                _ => Beside::Unknown,
            };
            let mut new = new;
            if let (Some(own), Some(apart)) = (&options.own, &mut apart) {
                apart.heeds = own.doubts() < DOUBTS && other.is_none() && theirs.is_none();
                let clean = apart.hear(&new, own);
                match beside {
                    Beside::Sounds if !own.is_near_by(FADED) && !own.rings() => other = Some(Instant::now()),
                    Beside::Silent if other.is_some_and(|at| at.elapsed() > SILENT) => other = None,
                    _ => {}
                }
                // It speaks again, after them.
                if theirs.is_some_and(|theirs| own.began().is_some_and(|began| began > theirs.since)) {
                    theirs = None;
                }
                // They were speaking when it began, or they begin over it.
                let were = deaf.why().is_none() && (speaking || locked(queue).voiced >= WORD);
                let begin = || own.doubts() < DOUBTS && voice.is_some_and(|at| at.elapsed() < JUST) && apart.is_somebody(own.doubts());
                // Also in the moment after its last word.
                let sounds = own.is_heard() || deaf.why() == Some(Covered::OwnVoice);
                if theirs.is_none() && other.is_none() && sounds && (were || begin()) {
                    let now = Instant::now();
                    theirs = Some(Theirs { since: now, heard: were });
                    let mut since = now;
                    if !were {
                        // With what was heard before it was noticed.
                        deaf = Deaf::default();
                        frames.clear();
                        new = apart.since_they_began();
                        since = now.checked_sub(Duration::from_secs_f64(new.len() as f64 / RATE as f64)).unwrap_or(now);
                    }
                    out.send(Event::CutsIn(since));
                } else if theirs.is_some() || apart.is_ready() {
                    new = clean;
                }
                if let Some(Theirs { since, heard }) = theirs {
                    // No person goes on when Meccha is silent and something
                    // else is played.
                    let another = other.is_some_and(|at| at > since);
                    if !heard && (another || since.elapsed() > NOBODY) {
                        out.send(Event::Said(Transcript::default(), since));
                        theirs = None;
                    } else if another || heard && !own.is_heard() && !speaking && beside != Beside::Sounds {
                        theirs = None;
                    }
                }
            }
            let covered = options.own.as_ref().and_then(|own| match (own.is_heard(), beside) {
                _ if theirs.is_some() => None,
                (true, _) => Some(Covered::OwnVoice),
                (false, Beside::Sounds) if own.is_near() => Some(Covered::OwnVoice),
                (false, Beside::Sounds) if own.rings() => None,
                (false, Beside::Sounds) => Some(Covered::Loudspeaker),
                _ => None,
            });
            let before = deaf.why();
            if let Some(why) = covered {
                let mut cut = false;
                if before.is_none() {
                    let mut queue = locked(queue);
                    cut = queue.voiced >= WORD;
                    (queue.voiced, queue.drops) = (0, true);
                    queue.sound.clear();
                    queue.speech.clear();
                    queue.beside.clear();
                    spoilt |= cut && options.goes_on.is_none();
                }
                deaf.begins(why, cut);
                let ready = |own: &OwnVoice| own.doubts() < DOUBTS && other.is_none() && apart.as_ref().is_some_and(Apart::is_ready);
                let learns = |own: &OwnVoice| apart.is_some() && own.doubts() < DOUBTS && own.began().is_some_and(|began| began.elapsed() < LEARNS);
                match &options.own {
                    // Its own voice hides nobody where it is told apart.
                    Some(own) if why == Covered::OwnVoice && ready(own) => {
                        if told.take().is_some() {
                            out.send(Event::Deaf(None));
                        }
                    }
                    Some(own) if why == Covered::OwnVoice && learns(own) && !cut => {}
                    _ if told == Some(why) => {}
                    _ => {
                        told = Some(why);
                        out.send(Event::Deaf(Some(Deafened { why, cut })));
                    }
                }
            }
            levels.extend_from_slice(&new);
            for part in levels.chunks_exact(LEVEL) {
                let level = level(if deaf.why().is_some() { &[0.0; LEVEL] } else { part }, speaking);
                out.level(level);
                condition.hear(part, speaking, Instant::now());
            }
            levels.drain(..levels.len() - levels.len() % LEVEL);
            let changed = condition.change(Instant::now());
            let loading = began.elapsed() >= LOADS && !locked(queue).ready;
            if changed.is_some() || loading != loads {
                loads = loading;
                trouble = changed.unwrap_or(trouble);
                let waits = || Notice {
                    kind: NoticeKind::Loading,
                    message: "The speech model is still loading, which takes longest the first time. Go on speaking: your words are kept, and are here as soon as it is ready".into(),
                };
                out.send(Event::Notice(trouble.clone().or_else(|| loading.then(waits))));
            }
            frames.extend_from_slice(&new);
            let whole = frames.len() - frames.len() % FRAME;
            let mut speech = Vec::with_capacity(whole / FRAME);
            for frame in frames[..whole].chunks_exact_mut(FRAME) {
                let mut probability = detector(frame);
                if probability > super::live::SPEECH {
                    voice = Some(Instant::now());
                }
                if deaf.takes(covered.is_some(), probability > super::live::SPEECH) || spoilt {
                    frame.fill(0.0);
                    probability = 0.0;
                }
                if let Some(theirs) = &mut theirs {
                    theirs.heard |= probability > super::live::SPEECH;
                }
                speech.push(probability > super::live::SPEECH);
                quiet = if probability > super::live::SPEECH { Duration::ZERO } else { quiet + frame_time };
                let now = probability > 0.5 || (speaking && quiet < Duration::from_millis(350));
                if now != speaking {
                    speaking = now;
                    spoken |= now;
                    out.send(Event::State(if now { State::Speech } else { State::Listening }));
                }
            }
            if covered.is_none() && deaf.why().is_none() && told.take().is_some() {
                out.send(Event::Deaf(None));
            }
            if whole > 0 {
                let mut queue = locked(queue);
                queue.sound.extend(frames.drain(..whole));
                queue.beside.extend(speech.iter().map(|_| beside));
                queue.voiced += speech.iter().filter(|s| **s).count();
                queue.speech.extend(speech);
                queue.at = Some(Instant::now());
            }
        }
        drop(source);
        frames.extend(resampler.finish());
        if !frames.is_empty() && deaf.why().is_none() && !spoilt {
            frames.resize(frames.len().next_multiple_of(FRAME), 0.0);
            let speech = frames.chunks_exact(FRAME).map(|f| detector(f) > super::live::SPEECH).collect::<Vec<_>>();
            let mut queue = locked(queue);
            queue.sound.extend(frames);
            queue.beside.extend(speech.iter().map(|_| Beside::Unknown));
            queue.speech.extend(speech);
        }
        Ok(())
    }

    /// After the microphone failed: the default one, if it comes back soon.
    fn reopen(&self, out: &Output) -> Option<Box<dyn Source>> {
        for _ in 0..10 {
            if out.stopped() {
                return None;
            }
            if let Ok(source) = self.0.open(None) {
                return Some(source);
            }
            out.wait(Duration::from_millis(300));
        }
        None
    }

    fn recognize(&self, options: &Listen, out: &Output, queue: &Mutex<Queue>) {
        let mut dictation = match self.0.listener(options) {
            Ok(listener) => {
                locked(queue).ready = true;
                Dictation::new(listener)
            }
            Err(error) => {
                close(out, queue);
                if !out.cancelled() {
                    out.fail(error, String::new());
                }
                return;
            }
        };
        dictation.answers = options.goes_on.is_some();
        let mut samples = 0;
        let mut said = Said::default();
        // The last speech before the halt that was told.
        let mut told = None;
        loop {
            let (sound, speech, beside, closed, at, drops) = {
                let mut queue = locked(queue);
                let drops = std::mem::take(&mut queue.drops);
                (std::mem::take(&mut queue.sound), std::mem::take(&mut queue.speech), std::mem::take(&mut queue.beside), queue.closed, queue.at, drops)
            };
            if out.cancelled() {
                return;
            }
            samples += sound.len();
            let idle = sound.is_empty();
            if drops {
                dictation = dictation.drop_all();
                if let Some((from, _)) = said.over(at.unwrap_or_else(Instant::now)) {
                    out.send(Event::Said(Transcript::default(), from));
                }
            }
            dictation.add(&sound, &speech);
            said.hear(&speech, &beside);
            if closed {
                break;
            }
            let mut worked = dictation.work();
            // Something began to sound meanwhile: half of what they said.
            if locked(queue).drops && worked.is_ok() {
                continue;
            }
            let quiet = said.quiet();
            if let (Some(pause), Some(quiet), Ok(new)) = (options.goes_on, quiet, &worked) {
                // Words that were not heard yet say nothing about the end; a
                // server hears them only when it is there.
                let known = dictation.heard_all() || !dictation.listener.live();
                if known && quiet >= pause(&dictation.shown().text()) {
                    if *new {
                        out.send(Event::Text(dictation.shown().clone()));
                    }
                    worked = dictation.take(Upto::End).map(|words| {
                        let words: Vec<Word> = words.into_iter().map(|timed| timed.word).collect();
                        if let Some((from, to)) = said.over(at.unwrap_or_else(Instant::now)) {
                            locked(queue).voiced = 0;
                            let text: String = words.iter().map(|w| w.text.as_str()).collect();
                            out.send(Event::Said(Transcript { text: text.trim().to_string(), words, recorded: to - from, beside: said.beside.unwrap_or_default() }, from));
                        }
                        false
                    });
                }
            }
            match worked {
                Ok(true) => out.send(Event::Text(dictation.shown().clone())),
                Ok(false) if idle => std::thread::sleep(Duration::from_millis(10)),
                Ok(false) => {}
                Err(error) => {
                    close(out, queue);
                    return out.fail(recognition(error), dictation.shown().text());
                }
            }
            if options.goes_on.is_some() && told != Some(said.last) && said.quiet().is_some_and(|quiet| quiet >= HALT) && dictation.heard_all() {
                told = Some(said.last);
                out.send(Event::SoFar(dictation.shown().text().trim().to_string()));
            }
        }
        out.send(Event::State(State::Finishing));
        let live = dictation.shown().text();
        let words = dictation.finish();
        if out.cancelled() {
            return;
        }
        let ended = locked(queue).error.take();
        match (words, ended) {
            (Err(error), _) => out.fail(recognition(error), live),
            (Ok(words), Some(error)) => out.fail(error, words.iter().map(|w| w.text.as_str()).collect()),
            (Ok(words), None) => out.send(Event::Final(Transcript {
                text: words.iter().map(|w| w.text.as_str()).collect(),
                words,
                recorded: Duration::from_secs_f64(samples as f64 / RATE as f64),
                beside: said.beside.unwrap_or_default(),
            })),
        }
    }
}

// ── The real parts ──────────────────────────────────────────────────────

/// This machine's microphones and the downloaded model, or the person's own
/// transcription server.
pub struct Local {
    settings: Result<Settings, VoiceError>,
    models: PathBuf,
    loaded: Arc<Mutex<Loaded>>,
}

#[derive(Default)]
struct Loaded {
    model: Option<Arc<SpeechModel>>,
    used: Option<Instant>,
}

impl Local {
    pub fn new() -> Local {
        Local { settings: Settings::load(), models: env::model_folder(), loaded: Arc::default() }
    }

    /// What has to be here: everything, or with a server only the detector,
    /// which always runs on this machine.
    fn package(&self) -> &'static download::Package {
        match &self.settings {
            Ok(Settings { server: Some(_), .. }) => &download::HEARING,
            _ => &download::SPEECH,
        }
    }

    fn model(&self) -> Result<Arc<SpeechModel>, VoiceError> {
        let mut loaded = locked(&self.loaded);
        loaded.used = Some(Instant::now());
        self.unload_later();
        if let Some(model) = &loaded.model {
            return Ok(model.clone());
        }
        if let Some(free) = free_memory().filter(|free| *free < MEMORY) {
            return Err(VoiceError::new(
                ErrorKind::NoRoom,
                format!("The speech model needs about 1 GB of memory, and {} is free", download::size_text(free)),
                "Close something large, then try again",
            ));
        }
        let folder = download::SPEECH.folder(&self.models);
        let model = SpeechModel::load(&folder, download::ENCODER, download::DECODER).map_err(|e| self.damaged(e))?;
        Ok(loaded.model.insert(Arc::new(model)).clone())
    }

    fn detector_of(&self, package: &download::Package) -> Result<Detector, VoiceError> {
        let path = package.folder(&self.models).join(download::DETECTOR);
        let detector = SpeechDetector::load(&path).map_err(|e| self.damaged(e))?;
        let mut memory = Memory::default();
        // If it ever fails, treat everything as speech: nothing is lost.
        Ok(Box::new(move |frame| detector.hear(&mut memory, frame).unwrap_or(1.0)))
    }

    fn damaged(&self, error: Error) -> VoiceError {
        let folder = self.package().folder(&self.models);
        VoiceError::new(ErrorKind::ModelDamaged, format!("The speech model cannot be loaded ({error})"), format!("Remove {} and download it again", folder.display()))
    }

    /// Gives the memory back once voice has not been used for a while.
    fn unload_later(&self) {
        let loaded = self.loaded.clone();
        super::spawn("voice-unload", move || {
            std::thread::sleep(KEEP_LOADED);
            let mut loaded = locked(&loaded);
            if loaded.used.is_some_and(|used| used.elapsed() >= KEEP_LOADED) {
                loaded.model = None;
            }
        });
    }
}

/// Memory that can be used without harm, where the system tells.
fn free_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    Some(line.trim().trim_end_matches(" kB").parse::<u64>().ok()? * 1024)
}

impl Parts for Local {
    fn readiness(&self) -> Readiness {
        match &self.settings {
            Err(error) => Readiness::Unavailable(error.clone()),
            Ok(settings) => {
                if let Some(Err(error)) = settings.server.as_ref().map(server::check) {
                    return Readiness::Unavailable(error);
                }
                let package = self.package();
                if package.installed(&self.models) {
                    Readiness::Ready
                } else {
                    Readiness::NeedsModel(package.offer(&self.models))
                }
            }
        }
    }

    fn microphones(&self) -> Result<Vec<Microphone>, VoiceError> {
        capture::list(&env::var)
    }

    fn preferred(&self) -> Option<String> {
        self.settings.as_ref().ok()?.microphone.clone()
    }

    fn open(&self, microphone: Option<&str>) -> Result<Box<dyn Source>, VoiceError> {
        capture::open(microphone, &env::var)
    }

    fn detector(&self) -> Result<Detector, VoiceError> {
        self.detector_of(self.package())
    }

    fn listener(&self, options: &Listen) -> Result<Box<dyn Listener>, VoiceError> {
        let settings = self.settings.clone()?;
        let language = options.language.clone().or(settings.language.clone());
        if let Some(server) = &settings.server {
            return Ok(Box::new(server::Remote::new(server, language)?));
        }
        let model = self.model()?;
        if let Some(code) = language.as_deref().filter(|code| !model.vocabulary.languages().any(|l| l == *code)) {
            let known = model.vocabulary.languages().collect::<Vec<_>>().join(", ");
            return Err(VoiceError::new(
                ErrorKind::Settings,
                format!("The speech model does not know the language \"{code}\""),
                format!("Choose one of {known}, or set up a transcription server that knows it"),
            ));
        }
        let request = Request { language, clean: settings.fillers == Some(false) };
        let vocabulary = settings.vocabulary.iter().chain(&options.vocabulary).cloned().collect();
        Ok(Box::new(Recognizer::new(model, request, vocabulary)))
    }

    /// Always by the model on this machine, also where the person's own voice
    /// goes to a server: that was allowed for dictating, not for this.
    fn scribe(&self, language: Option<String>) -> Result<Scribe, Readiness> {
        if !download::SPEECH.installed(&self.models) {
            return Err(Readiness::NeedsModel(download::SPEECH.offer(&self.models)));
        }
        let load = || -> Result<Scribe, VoiceError> {
            let detector = self.detector_of(&download::SPEECH)?;
            let mut listener = Recognizer::new(self.model()?, Request { language, clean: false }, Vec::new());
            listener.timed = true;
            Ok(Scribe { detector, listener: Box::new(listener) })
        };
        load().map_err(Readiness::Unavailable)
    }

    fn download(&self, progress: &mut dyn FnMut(DownloadEvent) -> bool) {
        self.package().fetch(&self.models, progress);
    }
}
