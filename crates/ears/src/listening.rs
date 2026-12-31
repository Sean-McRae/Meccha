//! One listening: it goes on beside everything else until it is ended, and
//! at any time gives what was heard since it was last asked. One thread
//! takes the sound in and measures it, another writes down what is said, as
//! fast as this machine can. An hour costs time, not memory: measures are
//! kept short by the minute, words as text, and sound that waits for the
//! recogniser lies in a file once it is more than ten minutes.

use crate::keep::{Backlog, Wav};
use crate::{Doubt, Played, Result, Target, CHANNELS, RATE};
use meccha_voice::live::{Along, Dictation, Listener, Timed, Upto, SPEECH};
use meccha_voice::model::Error;
use meccha_voice::sound::Resampler;
use meccha_voice::vad::FRAME;
use meccha_voice::{Readiness, Scribe, Word};
use meccha_watch::moments::{Moment, Moments, What};
use meccha_watch::{Hearing, Sounds};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What the recogniser hears.
const SPOKEN: usize = meccha_voice::features::RATE;
/// Measures are made in pieces of this length, in seconds.
const PIECE: f64 = 60.0;
/// Below this a listener hears nothing (as in `crates/watch`), in dB.
const SILENT: f32 = -55.0;
/// Sound goes to the recogniser in parts of at most this many samples.
const PART: usize = SPOKEN * 2 / FRAME * FRAME;
/// So much of it at once while somebody reads along: all that came during the
/// last pass, or the next one would hear old sound and fall further behind.
const NEWEST: usize = SPOKEN * 10 / FRAME * FRAME;

pub struct Options {
    /// Write down what is said.
    pub words: bool,
    /// Keep the sound here, as a WAV file.
    pub keep: Option<PathBuf>,
    /// A folder of the session, for sound that has to wait.
    pub scratch: PathBuf,
}

/// Loads what writes the words down; called on the thread that uses it.
pub type Scribes = Box<dyn FnOnce() -> std::result::Result<Scribe, Readiness> + Send>;
/// Opens what is played; called on the thread that reads it.
pub type Opens = Box<dyn FnOnce() -> Result<Box<dyn Played>> + Send>;
/// Told how a beginning ended that took longer than [`SOON`].
pub type Then = Box<dyn FnOnce(Result<()>) + Send>;

/// A system opens its sound in less than this, unless it waits for something:
/// macOS for the person's answer. Nobody is held longer.
const SOON: Duration = Duration::from_secs(2);

/// Told of each step, on the thread that made it: be quick.
pub type Follows = Arc<dyn Fn(&Step) + Send + Sync>;

/// What is new, the moment it is known.
pub struct Step<'a> {
    /// Seconds heard so far, and when the newest of it was taken in.
    pub at: f64,
    pub taken: Instant,
    pub moments: &'a [Moment],
    /// How long nothing has been heard; `None`: nothing was heard at all yet.
    pub quiet: Option<f64>,
    pub open: Option<bool>,
    /// The silence of now may be none, and why.
    pub doubt: Option<&'static str>,
    /// More words, or other ones.
    pub words: bool,
    pub ended: Option<&'a str>,
}

/// Words as they stand: those that are final, each given once, and those
/// that may still change, with when they began.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub lines: Vec<Line>,
    pub unfinished: String,
    pub since: f64,
}

/// Something said, and when: seconds since the listening began.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub at: f64,
    pub to: f64,
    pub text: String,
}

/// One piece of sound in short.
#[derive(Clone, Debug, PartialEq)]
pub struct Brief {
    pub from: f64,
    pub to: f64,
    /// LUFS; `None` for next to nothing.
    pub loud: Option<f32>,
    /// Beats a minute, where they are steady.
    pub beat: Option<f32>,
    /// Where nothing was heard.
    pub silent: Vec<(f64, f64)>,
}

/// Whether what was said is written down.
#[derive(Clone, Debug, PartialEq)]
pub enum Written {
    /// Nobody asked for words.
    No,
    /// All up to this second.
    Upto(f64),
    /// The recogniser is not here or cannot run.
    Cannot(Readiness),
}

/// What was heard since the last time.
pub struct Heard {
    pub from: f64,
    pub to: f64,
    pub lines: Vec<Line>,
    /// What is being said just now; it comes again, whole, the next time.
    pub unfinished: String,
    /// What happened in the sound.
    pub moments: Vec<Moment>,
    pub briefs: Vec<Brief>,
    /// The closer measures, when all of it was one piece.
    pub sounds: Option<Sounds>,
    pub written: Written,
    /// Why it ended, if nobody ended it.
    pub ended: Option<String>,
    /// Whether the program has its sound open, where that is known.
    pub open: Option<bool>,
    /// Where nothing came although something may have been played: this is
    /// not silence, it is not known. And why.
    pub unsure: Vec<(f64, f64)>,
    pub doubt: Option<&'static str>,
    /// How long after they were said words came, as [`Listening::late`].
    pub late: Option<f64>,
    /// As [`Listening::loading`].
    pub loading: Option<f64>,
}

impl Heard {
    /// Nothing at all was heard.
    pub fn silence(&self) -> bool {
        self.lines.is_empty() && self.unfinished.is_empty() && self.briefs.iter().all(|b| b.silent.iter().map(|s| s.1 - s.0).sum::<f64>() >= (b.to - b.from) * 0.98 - 0.05)
    }
}

enum Words {
    Off,
    Loading,
    On,
    /// The sound has ended and all of it is written.
    Done,
    Cannot(Readiness),
}

struct State {
    /// Whether the sound could be opened; `None`: the system has not said yet.
    opened: Option<bool>,
    then: Option<Then>,
    /// The file of `kept`, while nothing was heard.
    file: Option<PathBuf>,
    /// Frames taken in.
    frames: u64,
    hearing: Option<Hearing>,
    /// Where the piece that is being measured began, in frames.
    began: u64,
    briefs: Vec<Brief>,
    /// Up to where it was told.
    told: f64,
    /// When something was last heard, and what is there now, in dB.
    loud: Option<f64>,
    level: f32,
    open: Option<bool>,
    /// Now, as [`Played::doubt`].
    doubt: Option<&'static str>,
    /// The latest reason, also when it is over.
    why: Option<&'static str>,
    unsure: Vec<(f64, f64)>,
    moments: Vec<Moment>,
    kept: Option<Wav>,
    not_kept: Option<String>,
    ended: Option<String>,

    words: Words,
    /// Since when the recogniser is being loaded.
    loads: Instant,
    waits: Backlog,
    /// Samples given to the recogniser's queue, and those it is done with.
    given: u64,
    done: u64,
    /// Asked for: everything said up to this sample.
    asked: Option<u64>,
    lines: Vec<Line>,
    unfinished: String,
    /// When the unfinished words began.
    since: f64,
    /// Until when the newest word was said that was there so far, and how
    /// late the latest ones came.
    newest: f64,
    late: VecDeque<f64>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    stop: AtomicBool,
    /// Nobody will ask any more.
    dropped: AtomicBool,
    /// Somebody waits for words, or reads along: write them down while they
    /// are said.
    eager: AtomicBool,
    along: AtomicBool,
    follows: Mutex<Option<Follows>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn tell(&self, step: &Step) {
        let follows = self.follows.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(follows) = follows {
            follows(step);
        }
    }
}

/// Ends when it is dropped.
pub struct Listening {
    target: Target,
    shared: Arc<Shared>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.shared.dropped.store(true, Ordering::Relaxed);
        self.end();
    }
}

fn seconds(frames: u64) -> f64 {
    frames as f64 / RATE as f64
}

impl Listening {
    /// Hear what this computer plays. Returns once it is open, or while it
    /// still [waits](Self::waits); `scribes` as [`meccha_voice::Voice::scribe`].
    pub fn start(target: Target, options: Options, scribes: Scribes) -> Result<Listening> {
        let what = target.clone();
        Listening::over(target, options, Box::new(move || crate::open(&what)), scribes)
    }

    /// Hear anything that is played.
    pub fn over(target: Target, options: Options, opens: Opens, scribes: Scribes) -> Result<Listening> {
        let kept = match &options.keep {
            Some(path) => Some(Wav::create(path).map_err(|e| format!("The sound cannot be kept at {}: {e}", path.display()))?),
            None => None,
        };
        let state = State {
            opened: None,
            then: None,
            file: options.keep.clone(),
            frames: 0,
            hearing: None,
            began: 0,
            briefs: Vec::new(),
            told: 0.0,
            loud: None,
            level: -100.0,
            open: None,
            doubt: None,
            why: None,
            unsure: Vec::new(),
            moments: Vec::new(),
            kept,
            not_kept: None,
            ended: None,
            words: if options.words { Words::Loading } else { Words::Off },
            loads: Instant::now(),
            waits: Backlog::new(&options.scratch),
            given: 0,
            done: 0,
            asked: None,
            lines: Vec::new(),
            unfinished: String::new(),
            since: 0.0,
            newest: 0.0,
            late: VecDeque::new(),
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
            eager: AtomicBool::new(false),
            along: AtomicBool::new(false),
            follows: Mutex::new(None),
        });
        let ears = shared.clone();
        spawn("ears", move || {
            let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(opens)).unwrap_or_else(|_| Err("Listening could not begin.".into()));
            let Some(mut source) = ears.opened(opened) else { return };
            if options.words {
                let pen = ears.clone();
                let begun = spawn("ears-words", move || {
                    let run = std::panic::AssertUnwindSafe(|| pen.write(scribes));
                    if !matches!(std::panic::catch_unwind(run), Ok(Ok(()))) {
                        pen.no_words(stopped("The speech model stopped"));
                    }
                });
                if let Err(why) = begun {
                    ears.no_words(stopped(&why));
                }
            }
            let run = std::panic::AssertUnwindSafe(|| ears.hear(source.as_mut()));
            let end = std::panic::catch_unwind(run).unwrap_or_else(|_| Err("something went wrong inside while listening".into()));
            // Closed before anybody is told that it is over.
            drop(source);
            let why = end.err().unwrap_or_default();
            let mut state = ears.lock();
            state.ended = Some(why.clone());
            state.kept = None;
            let at = seconds(state.frames);
            drop(state);
            ears.changed.notify_all();
            ears.tell(&Step { at, taken: Instant::now(), moments: &[], quiet: None, open: None, doubt: None, words: false, ended: Some(&why) });
        })?;
        let ears = Listening { target, shared };
        ears.until_open(SOON);
        let state = ears.shared.lock();
        let failed = if state.opened == Some(false) { state.ended.clone() } else { None };
        drop(state);
        failed.map_or(Ok(ears), Err)
    }

    /// Waits until the sound is open, at most so long; gives whether it is.
    pub fn until_open(&self, most: Duration) -> bool {
        let until = Instant::now() + most;
        let mut state = self.shared.lock();
        while state.opened.is_none() && state.ended.is_none() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = self.shared.changed.wait_timeout(state, left).unwrap_or_else(|p| p.into_inner()).0;
        }
        state.opened == Some(true)
    }

    /// The system has not opened the sound yet. It begins by itself once it
    /// does.
    pub fn waits(&self) -> bool {
        let state = self.shared.lock();
        state.opened.is_none() && state.ended.is_none()
    }

    /// Be told once how the waiting ended, but not when [`Self::end`] ended
    /// it. `false`: it does not wait any more, and nobody will be told.
    pub fn then(&self, then: Then) -> bool {
        let mut state = self.shared.lock();
        let waits = state.opened.is_none() && state.ended.is_none();
        if waits {
            state.then = Some(then);
        }
        waits
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// Seconds heard so far.
    pub fn seconds(&self) -> f64 {
        seconds(self.shared.lock().frames)
    }

    /// How long nothing has been heard. `None`: nothing was heard at all yet.
    pub fn quiet_for(&self) -> Option<f64> {
        let state = self.shared.lock();
        state.loud.map(|at| seconds(state.frames) - at)
    }

    /// When something was heard last, in seconds since the beginning.
    pub fn last_heard(&self) -> Option<f64> {
        self.shared.lock().loud
    }

    /// Something was heard since the last [`Self::heard`].
    pub fn anything_new(&self) -> bool {
        let state = self.shared.lock();
        state.loud.is_some_and(|at| at > state.told)
    }

    /// Whether the program has its sound open, where that is known.
    pub fn open(&self) -> Option<bool> {
        self.shared.lock().open
    }

    /// Whether the silence of just now may be none.
    pub fn in_doubt(&self) -> bool {
        self.shared.lock().doubt.is_some()
    }

    /// How loud it is now, in dB below full.
    pub fn level(&self) -> f32 {
        self.shared.lock().level
    }

    /// It still goes on.
    pub fn is_on(&self) -> bool {
        self.shared.lock().ended.is_none() && !self.shared.stop.load(Ordering::Relaxed)
    }

    /// Words are written down (or will be, once the model is loaded).
    pub fn writes(&self) -> bool {
        matches!(self.shared.lock().words, Words::Loading | Words::On | Words::Done)
    }

    /// Why no words are written, where that is so.
    pub fn cannot_write(&self) -> Option<Readiness> {
        match &self.shared.lock().words {
            Words::Cannot(why) => Some(why.clone()),
            _ => None,
        }
    }

    /// Write words down while they are said, not only at the end of a
    /// sentence: more work, for as long as somebody waits for certain words.
    pub fn eager(&self, on: bool) {
        self.shared.eager.store(on, Ordering::Relaxed);
        self.shared.changed.notify_all();
    }

    /// The same for as long as somebody reads along.
    pub fn read_along(&self, on: bool) {
        self.shared.along.store(on, Ordering::Relaxed);
        self.shared.changed.notify_all();
    }

    /// Be told of everything new at once, in place of who was told before.
    pub fn follow(&self, follows: Option<Follows>) {
        *self.shared.follows.lock().unwrap_or_else(|p| p.into_inner()) = follows;
    }

    /// Returns when something is new, at the latest after `most`.
    pub fn stir(&self, most: Duration) {
        let state = self.shared.lock();
        drop(self.shared.changed.wait_timeout(state, most));
    }

    /// The words since they were last given, here or by [`Self::heard`].
    pub fn words(&self) -> Said {
        let mut state = self.shared.lock();
        Said { lines: std::mem::take(&mut state.lines), unfinished: state.unfinished.clone(), since: state.since }
    }

    /// Whether something of this kind happened since the last [`Self::heard`].
    pub fn happened(&self, is: impl Fn(&What) -> bool) -> bool {
        self.shared.lock().moments.iter().any(|m| is(&m.what))
    }

    /// Whether anything at all was said since the last [`Self::heard`].
    pub fn spoken(&self) -> bool {
        let state = self.shared.lock();
        !state.lines.is_empty() || !state.unfinished.is_empty()
    }

    /// Whether these words were said since the last [`Self::heard`]; capitals,
    /// punctuation and spaces do not count.
    pub fn said(&self, words: &str) -> bool {
        self.times_said(words) > 0
    }

    /// How often.
    pub fn times_said(&self, words: &str) -> usize {
        let wanted = letters(words);
        let state = self.shared.lock();
        let all: String = state.lines.iter().map(|l| l.text.as_str()).chain([state.unfinished.as_str()]).map(letters).collect::<Vec<_>>().join(" ");
        if wanted.is_empty() { 0 } else { format!(" {all} ").matches(&format!(" {wanted} ")).count() }
    }

    /// All words since the last [`Self::heard`], those that may still change
    /// too.
    pub fn so_far(&self) -> String {
        let state = self.shared.lock();
        state.lines.iter().map(|l| l.text.as_str()).chain([state.unfinished.as_str()]).collect::<Vec<_>>().join(" ")
    }

    /// The last thing that was said, to show how far it is.
    pub fn latest(&self) -> Option<String> {
        let state = self.shared.lock();
        Some(state.unfinished.clone()).filter(|u| !u.is_empty()).or_else(|| state.lines.last().map(|l| l.text.clone()))
    }

    /// How many seconds after it was said a word is there, typically, while
    /// somebody waits for words: what this machine needs to write them down.
    pub fn late(&self) -> Option<f64> {
        self.shared.lock().typical()
    }

    /// For how many seconds the speech model has been loading. Until it is
    /// there no word can be written down, and all that is said is kept.
    pub fn loading(&self) -> Option<f64> {
        self.shared.lock().loading()
    }

    /// Hear no more. What was heard is still there to be asked for.
    pub fn end(&self) {
        let mut state = self.shared.lock();
        self.shared.stop.store(true, Ordering::Relaxed);
        if state.opened.is_none() && state.ended.is_none() {
            // Whatever the system opens late is closed again by its thread.
            state.never(String::new());
        }
        drop(state);
        self.shared.changed.notify_all();
    }

    /// Hear no more, and return once the sound is closed.
    pub fn close(&self) {
        self.end();
        let mut state = self.shared.lock();
        let until = Instant::now() + Duration::from_secs(5);
        while state.ended.is_none() && Instant::now() < until {
            state = self.shared.changed.wait_timeout(state, Duration::from_millis(100)).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    /// Everything since the last time. Waits for the words up to now, but not
    /// longer than `patience`, and not when `stop` is set: then the rest
    /// comes the next time.
    pub fn heard(&self, patience: Duration, stop: &AtomicBool) -> Heard {
        let until = Instant::now() + patience;
        let mut state = self.shared.lock();
        // The first words of the first listening wait for the model.
        let goal = state.given;
        if state.opened == Some(true) && matches!(state.words, Words::Loading | Words::On) {
            state.asked = Some(goal);
            self.shared.changed.notify_all();
            while matches!(state.words, Words::Loading | Words::On) && (state.asked.is_some() || state.ended.is_some()) && Instant::now() < until && !stop.load(Ordering::Relaxed) {
                state = self.shared.changed.wait_timeout(state, Duration::from_millis(50)).unwrap_or_else(|p| p.into_inner()).0;
            }
        }
        let (from, to) = (state.told, seconds(state.frames));
        state.told = to;
        let unsure: Vec<(f64, f64)> = std::mem::take(&mut state.unsure).into_iter().map(|u| (u.0.max(from), u.1)).filter(|u| u.1 > u.0).collect();
        let doubt = if unsure.is_empty() { None } else { state.why };
        // Where the sound only stopped coming nothing stopped or began.
        let edge = |m: &Moment| matches!(m.what, What::Starts { .. } | What::Stops { .. } | What::Again { .. }) && unsure.iter().any(|u| m.at > u.0 - 0.1 && m.at < u.1 + 0.1);
        let moments = std::mem::take(&mut state.moments).into_iter().filter(|m| !edge(m)).collect();
        let whole = state.briefs.is_empty();
        let sounds = state.close_piece();
        Heard {
            from,
            to,
            lines: std::mem::take(&mut state.lines),
            unfinished: state.unfinished.clone(),
            moments,
            briefs: std::mem::take(&mut state.briefs),
            sounds: sounds.filter(|_| whole),
            written: match &state.words {
                Words::Off => Written::No,
                Words::Cannot(why) => Written::Cannot(why.clone()),
                Words::Loading => Written::Upto(0.0),
                Words::Done => Written::Upto(to),
                Words::On if state.asked.is_none() => Written::Upto(to),
                Words::On => Written::Upto(state.done as f64 / SPOKEN as f64),
            },
            ended: state.ended.clone().filter(|e| !e.is_empty()).or_else(|| state.not_kept.take()),
            open: state.open,
            unsure,
            doubt,
            late: state.typical(),
            loading: state.loading(),
        }
    }
}

impl State {
    /// `to`: until when the newest word was said that is there now.
    fn came(&mut self, to: f64) {
        if to > self.newest + 0.01 {
            self.newest = to;
            self.late.push_back((seconds(self.frames) - to).max(0.0));
            if self.late.len() > 9 {
                self.late.pop_front();
            }
        }
    }

    fn loading(&self) -> Option<f64> {
        matches!(self.words, Words::Loading).then(|| self.loads.elapsed().as_secs_f64())
    }

    fn typical(&self) -> Option<f64> {
        let mut all: Vec<f64> = self.late.iter().copied().collect();
        all.sort_by(f64::total_cmp);
        all.get(all.len() / 2).copied()
    }

    /// It ends before anything was heard: no empty file stays behind.
    fn never(&mut self, why: String) {
        self.ended = Some(why);
        self.words = Words::Done;
        self.then = None;
        self.kept = None;
        self.file.take().iter().for_each(|path| drop(std::fs::remove_file(path)));
    }

    /// Notes since when what comes is not known to be silence.
    fn doubted(&mut self, doubt: Option<Doubt>) {
        let now = seconds(self.frames);
        if let Some(d) = doubt {
            let to = (now - d.to.as_secs_f64()).max(0.0);
            match self.unsure.last_mut().filter(|_| self.doubt.is_some()) {
                Some(last) => last.1 = to,
                None => self.unsure.push(((now - d.from.as_secs_f64()).max(0.0), to)),
            }
            self.why = Some(d.why);
        }
        self.doubt = doubt.filter(|d| d.to.is_zero()).map(|d| d.why);
    }

    /// Ends the piece that is being measured, puts it in short, and gives it.
    fn close_piece(&mut self) -> Option<Sounds> {
        let from = seconds(self.began);
        self.began = self.frames;
        let sounds = self.hearing.take()?.finish().ok()?;
        let brief = Brief {
            from,
            to: from + sounds.seconds(),
            loud: sounds.loudness(),
            beat: sounds.beat().filter(|b| b.1 > 0.6).map(|b| b.0),
            silent: sounds.silent().iter().map(|s| (s.0 + from, s.1 + from)).collect(),
        };
        self.briefs.push(brief);
        Some(sounds)
    }
}

impl Shared {
    /// The system has answered. Gives what is to be read, if anything is.
    fn opened(&self, opened: Result<Box<dyn Played>>) -> Option<Box<dyn Played>> {
        let mut state = self.lock();
        if state.ended.is_some() {
            // Ended while it waited. Closing may take the system its time:
            // not under the lock.
            drop(state);
            return None;
        }
        let then = state.then.take();
        state.opened = Some(opened.is_ok());
        let why = opened.as_ref().err().cloned();
        match &why {
            Some(why) => state.never(why.clone()),
            None => state.file = None,
        }
        drop(state);
        self.changed.notify_all();
        if let Some(why) = &why {
            self.tell(&Step { at: 0.0, taken: Instant::now(), moments: &[], quiet: None, open: None, doubt: None, words: false, ended: Some(why) });
        }
        if let Some(then) = then {
            then(why.map_or(Ok(()), Err));
        }
        opened.ok()
    }

    /// Until the end: take in what is played.
    fn hear(&self, source: &mut dyn Played) -> Result<()> {
        let mut to_spoken = Resampler::between(RATE, SPOKEN as u32);
        let mut moments = Moments::default();
        while !self.stop.load(Ordering::Relaxed) {
            let sound = source.read()?;
            let taken = Instant::now();
            let open = source.open();
            if sound.is_empty() {
                self.lock().open = open;
                continue;
            }
            let middle: Vec<f32> = sound.chunks_exact(CHANNELS).map(|f| f.iter().sum::<f32>() / CHANNELS as f32).collect();
            let level = meccha_voice::sound::decibels(&sound);
            let happened = moments.hear(&sound);
            let mut guard = self.lock();
            let state = &mut *guard;
            state.open = open;
            state.level = level;
            state.frames += middle.len() as u64;
            state.doubted(source.doubt());
            if level > SILENT {
                state.loud = Some(seconds(state.frames));
            }
            state.moments.extend(happened.iter().cloned());
            let at = seconds(state.frames);
            let step = Step { at, taken, moments: &happened, quiet: state.loud.map(|l| at - l), open, doubt: state.doubt, words: false, ended: None };
            state.hearing.get_or_insert_with(|| Hearing::new(RATE, CHANNELS, PIECE)).hear(&sound);
            if let Some(Err(e)) = state.kept.as_mut().map(|w| w.add(&sound)) {
                state.not_kept = Some(format!("The sound is no longer kept: {e}"));
                state.kept = None;
            }
            if matches!(state.words, Words::Loading | Words::On) {
                let spoken = to_spoken.push(&middle);
                state.given += spoken.len() as u64;
                state.waits.push(&spoken);
            }
            if seconds(state.frames - state.began) >= PIECE {
                state.close_piece();
            }
            drop(guard);
            self.changed.notify_all();
            self.tell(&step);
        }
        Ok(())
    }

    fn no_words(&self, why: Readiness) {
        let mut state = self.lock();
        state.words = Words::Cannot(why);
        state.waits.clear();
        state.asked = None;
        drop(state);
        self.changed.notify_all();
    }

    /// Until the end: write down what is said.
    fn write(&self, scribes: Scribes) -> std::result::Result<(), Error> {
        let Scribe { mut detector, listener } = match scribes() {
            Ok(s) => s,
            Err(why) => {
                self.no_words(why);
                return Ok(());
            }
        };
        self.lock().words = Words::On;
        let mut dictation = Dictation::new(Pen { listener, live: false });
        loop {
            let (part, asked, over) = {
                let mut state = self.lock();
                while state.waits.len() < FRAME && state.asked.is_none() && state.ended.is_none() {
                    state = self.changed.wait_timeout(state, Duration::from_millis(500)).unwrap_or_else(|p| p.into_inner()).0;
                }
                let wanted = self.eager.load(Ordering::Relaxed) || self.along.load(Ordering::Relaxed);
                let part = state.waits.take(if wanted { NEWEST } else { PART }, FRAME);
                // Ahead of the end of a sentence only when somebody waits for
                // words and this machine keeps up with the sound.
                dictation.listener.live = wanted && state.waits.len() <= PART;
                dictation.along = dictation.listener.live.then(Along::default);
                let next = state.done + part.len() as u64;
                let over = state.ended.is_some() && part.is_empty();
                (part, state.asked.is_some_and(|a| next + FRAME as u64 > a), over)
            };
            if self.dropped.load(Ordering::Relaxed) {
                return Ok(());
            }
            let speech: Vec<bool> = part.chunks_exact(FRAME).map(|f| detector(f) > SPEECH).collect();
            dictation.add(&part, &speech);
            dictation.work()?;
            // Who reads along wants to know what is final as soon as it is.
            let rests = dictation.along.is_some() && dictation.rests() >= BREAK;
            let upto = if over { Upto::End } else if asked || rests { Upto::Pause } else { Upto::Closed };
            let words = dictation.take(upto)?;
            let unfinished = if asked && !over { dictation.open()? } else { dictation.unfinished() };
            let mut state = self.lock();
            state.done += part.len() as u64;
            let new = !words.is_empty() || state.unfinished != unfinished;
            if let Some(to) = dictation.upto().or(words.last().map(|w| w.to)).filter(|_| dictation.listener.live) {
                state.came(to);
            }
            state.lines.extend(lines(&words));
            state.unfinished = unfinished;
            state.since = dictation.since();
            let at = seconds(state.frames);
            let step = Step { at, taken: Instant::now(), moments: &[], quiet: state.loud.map(|l| at - l), open: state.open, doubt: state.doubt, words: true, ended: None };
            if asked || over {
                state.asked = None;
            }
            if over {
                state.words = Words::Done;
            }
            drop(state);
            self.changed.notify_all();
            if new {
                self.tell(&step);
            }
            if over {
                return Ok(());
            }
        }
    }
}

/// The recogniser, working ahead or not.
struct Pen {
    listener: Box<dyn Listener>,
    live: bool,
}

impl Listener for Pen {
    fn transcribe(&mut self, sound: &[f32], speech: &[bool]) -> std::result::Result<Vec<Word>, Error> {
        self.listener.transcribe(sound, speech)
    }

    fn times(&self) -> Vec<(f64, f64)> {
        self.listener.times()
    }

    fn live(&self) -> bool {
        self.live
    }

    fn expect(&mut self, words: &[Word]) {
        self.listener.expect(words)
    }

    fn hurry(&mut self, on: bool) {
        self.listener.hurry(on)
    }
}

fn stopped(what: &str) -> Readiness {
    Readiness::Unavailable(meccha_voice::VoiceError::new(meccha_voice::ErrorKind::Internal, what, "Listen again"))
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> Result<()> {
    std::thread::Builder::new().name(name.into()).spawn(run).map(drop).map_err(|e| format!("Listening could not begin: {e}"))
}

/// Only what is spoken: letters and digits in words with one space between.
pub fn letters(text: &str) -> String {
    let spoken: String = text.to_lowercase().chars().filter(|c| *c != '\'' && *c != '’').map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    spoken.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A pause of this length between two words begins a new line.
const BREAK: f64 = 1.2;

/// Words as lines: one for each sentence, or for what stands between pauses.
fn lines(words: &[Timed]) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let mut new = true;
    for Timed { word, from, to } in words {
        let text = word.text.as_str();
        match out.last_mut().filter(|last| !new && from - last.to < BREAK) {
            Some(line) => {
                line.text.push_str(text);
                line.to = to.max(line.to);
            }
            None => out.push(Line { at: *from, to: *to, text: text.trim_start().to_string() }),
        }
        // "Yes." alone goes on in the same line as what follows.
        let said = out.last().map_or(0, |l| l.text.chars().count());
        new = said >= 24 && text.trim_end().ends_with(['.', '?', '!', '…']) || text.trim_end().ends_with(['。', '？', '！']);
    }
    out.retain(|l| !l.text.trim().is_empty());
    out
}

/// Where sound waits when the caller has no folder of its own.
pub fn some_folder() -> PathBuf {
    Path::new(&std::env::temp_dir()).join("meccha-ears")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays made-up sound as fast as it is read, on a clock of its own.
    struct Tape {
        at: usize,
        /// The value of each second; every word is one value.
        seconds: Vec<f32>,
        /// Wait at the end instead of ending.
        stays: bool,
        /// Silence from this second on may be none.
        deaf: usize,
    }

    impl Played for Tape {
        fn read(&mut self) -> Result<Vec<f32>> {
            let part = RATE as usize / 20;
            let Some(value) = self.seconds.get(self.at / RATE as usize) else {
                if self.stays {
                    std::thread::sleep(Duration::from_millis(2));
                    return Ok(Vec::new());
                }
                return Err("the tape is over".into());
            };
            // A tone, so that it is heard; its strength is the word. It comes
            // and goes softly.
            let soft = |i: usize| ((i % RATE as usize) as f32 / 2_400.0).min((RATE as usize - i % RATE as usize) as f32 / 2_400.0).min(1.0);
            let out = (self.at..self.at + part).flat_map(|i| [(i as f32 * 0.05).sin() * value * soft(i); 2]).collect();
            self.at += part;
            Ok(out)
        }
        fn open(&self) -> Option<bool> {
            Some(self.seconds.get(self.at / RATE as usize).is_some_and(|v| *v > 0.0))
        }
        fn doubt(&mut self) -> Option<Doubt> {
            let last = (self.at - 1) / RATE as usize;
            let silent = self.seconds[..=last].iter().rev().take_while(|v| **v == 0.0).count();
            let since = (last + 1 - silent).max(self.deaf) * RATE as usize;
            // Known a second after it began.
            (silent > 0 && self.at > since + RATE as usize).then(|| Doubt { from: Duration::from_secs_f64((self.at - since) as f64 / RATE as f64), to: Duration::ZERO, why: "The tape hung." })
        }
    }

    /// Hears a word in every second that sounds: its strength in hundredths.
    struct Hears(Vec<(f64, f64)>);

    impl Listener for Hears {
        fn transcribe(&mut self, sound: &[f32], speech: &[bool]) -> std::result::Result<Vec<Word>, Error> {
            self.0.clear();
            let mut out: Vec<Word> = Vec::new();
            let mut loudest = 0;
            for (n, (frame, spoken)) in sound.chunks(FRAME).zip(speech).enumerate() {
                let peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                let word = if *spoken { (peak * 100.0).round() as i32 } else { 0 };
                if word > 0 && loudest == 0 {
                    out.push(Word { text: String::new(), confidence: None });
                    self.0.push((n as f64 * 0.032, n as f64 * 0.032 + 0.5));
                }
                loudest = if word == 0 { 0 } else { loudest.max(word) };
                if let Some(last) = out.last_mut().filter(|_| word > 0) {
                    last.text = format!(" word{loudest}.");
                }
            }
            Ok(out)
        }
        fn times(&self) -> Vec<(f64, f64)> {
            self.0.clone()
        }
    }

    fn scribe() -> Scribes {
        Box::new(|| Ok(Scribe { detector: Box::new(|f: &[f32]| if f.iter().any(|s| s.abs() > 0.02) { 1.0 } else { 0.0 }), listener: Box::new(Hears(Vec::new())) }))
    }

    fn play(seconds: Vec<f32>, stays: bool, words: bool, scribes: Scribes) -> Listening {
        let options = Options { words, keep: None, scratch: std::env::temp_dir() };
        Listening::over(Target::Everything, options, Box::new(move || Ok(Box::new(Tape { at: 0, seconds, stays, deaf: usize::MAX / RATE as usize / 2 }))), scribes).unwrap()
    }

    fn all_of(l: &Listening) -> Heard {
        let until = Instant::now() + Duration::from_secs(60);
        while l.is_on() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        l.heard(Duration::from_secs(60), &AtomicBool::new(false))
    }

    #[test]
    fn what_was_said_comes_with_its_time_and_only_once() {
        let tape = vec![0.0, 0.0, 0.11, 0.0, 0.0, 0.22, 0.0, 0.0];
        let l = play(tape, true, true, scribe());
        while l.seconds() < 7.9 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let first = l.heard(Duration::from_secs(20), &AtomicBool::new(false));
        let said: Vec<(i64, &str)> = first.lines.iter().map(|l| (l.at.round() as i64, l.text.as_str())).collect();
        assert_eq!(said, [(2, "word11."), (5, "word22.")]);
        assert_eq!(first.written, Written::Upto(first.to));
        assert!(!first.silence() && first.sounds.is_some());
        let again = l.heard(Duration::from_secs(20), &AtomicBool::new(false));
        assert!(again.lines.is_empty() && again.from == first.to, "nothing is told twice");
        assert!(!l.anything_new());
        assert!(l.quiet_for().unwrap() > 1.5, "{:?}", l.quiet_for());
    }

    /// A system that stops passing sound on: that stretch is not known, and
    /// is told once.
    #[test]
    fn what_did_not_come_is_not_silence() {
        let options = Options { words: false, keep: None, scratch: std::env::temp_dir() };
        // Silent for a second, sound, then nothing for four, sound again.
        let tape = Tape { at: 0, seconds: vec![0.0, 0.3, 0.0, 0.0, 0.0, 0.0, 0.3], stays: true, deaf: 2 };
        let l = Listening::over(Target::Everything, options, Box::new(move || Ok(Box::new(tape))), scribe()).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while l.seconds() < 6.99 {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!l.in_doubt(), "it sounds again");
        let heard = l.heard(Duration::ZERO, &AtomicBool::new(false));
        let [(from, to)] = heard.unsure[..] else { panic!("{:?}", heard.unsure) };
        assert!((from - 2.0).abs() < 0.1 && (to - 6.0).abs() < 0.1, "{from} to {to}");
        assert_eq!(heard.doubt, Some("The tape hung."));
        // Nor did anything stop or start where it hung.
        let edges: Vec<f64> = heard.moments.iter().filter(|m| matches!(m.what, What::Starts { .. } | What::Stops { .. })).map(|m| m.at).collect();
        assert!(matches!(edges[..], [at] if (at - 1.0).abs() < 0.1), "{edges:?}");
        let again = l.heard(Duration::ZERO, &AtomicBool::new(false));
        assert!(again.unsure.is_empty() && again.doubt.is_none());
    }

    /// Whoever follows is told of each thing once, on the way, and words are
    /// given once, whoever asks first.
    #[test]
    fn who_follows_is_told_at_once() {
        let l = play(vec![0.0, 0.11, 0.0, 0.0, 0.22, 0.0, 0.0, 0.0, 0.33, 0.0, 0.0, 0.0], true, true, scribe());
        let told: Arc<Mutex<(Vec<Moment>, usize)>> = Arc::default();
        let to = told.clone();
        l.read_along(true);
        l.follow(Some(Arc::new(move |step: &Step| {
            let mut told = to.lock().unwrap();
            told.0.extend(step.moments.iter().cloned());
            told.1 += step.words as usize;
        })));
        let until = Instant::now() + Duration::from_secs(20);
        let mut lines = Vec::new();
        // After six seconds a pause of one ends a stretch.
        while lines.len() < 3 {
            assert!(Instant::now() < until, "{lines:?}");
            l.stir(Duration::from_millis(5));
            lines.extend(l.words().lines);
        }
        assert_eq!(lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["word11.", "word22.", "word33."]);
        let heard = l.heard(Duration::from_secs(20), &AtomicBool::new(false));
        assert!(heard.lines.is_empty(), "the words were given already");
        let starts = |all: &[Moment]| all.iter().filter(|m| matches!(m.what, What::Starts { .. })).map(|m| m.at.round() as i32).collect::<Vec<_>>();
        assert_eq!(starts(&heard.moments), [1, 4, 8]);
        let told = told.lock().unwrap();
        // The tape may have begun to play before anybody followed it.
        assert!(!starts(&told.0).is_empty() && starts(&heard.moments).ends_with(&starts(&told.0)) && told.1 > 0, "{told:?}");
        assert!(!l.happened(|_| true) && !l.spoken());
    }

    #[test]
    fn words_are_waited_for() {
        let l = play(vec![0.0, 0.33, 0.0, 0.0], true, true, scribe());
        l.eager(true);
        let until = Instant::now() + Duration::from_secs(20);
        while !l.said("Word33!") {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!l.said("word3") && !l.said("") && l.times_said("word33") == 1);
        // Final without being asked for, once nobody speaks any more.
        while l.words().lines.is_empty() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Made-up sound as it is played, ten times as fast.
    struct Quick(Tape, Instant);

    impl Played for Quick {
        fn read(&mut self) -> Result<Vec<f32>> {
            let due = Duration::from_secs_f64(self.0.at as f64 / RATE as f64 / 10.0);
            std::thread::sleep(due.saturating_sub(self.1.elapsed()));
            self.0.read()
        }
        fn open(&self) -> Option<bool> {
            self.0.open()
        }
    }

    /// Takes as long for each pass as three seconds of that sound, and notes
    /// how much of it a pass did not hear, for it came before it began.
    struct Slow(Hears, Arc<Mutex<Option<Arc<Shared>>>>, Arc<Mutex<Vec<f64>>>);

    impl Listener for Slow {
        fn transcribe(&mut self, sound: &[f32], speech: &[bool]) -> std::result::Result<Vec<Word>, Error> {
            if let Some(shared) = &*self.1.lock().unwrap() {
                self.2.lock().unwrap().push(shared.lock().waits.len() as f64 / SPOKEN as f64);
            }
            std::thread::sleep(Duration::from_millis(300));
            self.0.transcribe(sound, speech)
        }
        fn times(&self) -> Vec<(f64, f64)> {
            self.0.times()
        }
    }

    /// Where a pass takes long the next one hears all that came meanwhile, or
    /// words come later and later; and it is known how late they come.
    #[test]
    fn a_slow_machine_hears_the_newest_sound_and_says_how_late_words_come() {
        let (shared, missed): (Arc<Mutex<Option<Arc<Shared>>>>, Arc<Mutex<Vec<f64>>>) = Default::default();
        let (of, to) = (shared.clone(), missed.clone());
        let scribes: Scribes = Box::new(move || Ok(Scribe { detector: Box::new(|f: &[f32]| if f.iter().any(|s| s.abs() > 0.02) { 1.0 } else { 0.0 }), listener: Box::new(Slow(Hears(Vec::new()), of, to)) }));
        let seconds: Vec<f32> = (0..40).map(|n| if n % 2 == 1 { 0.1 + n as f32 / 100.0 } else { 0.0 }).collect();
        let options = Options { words: true, keep: None, scratch: std::env::temp_dir() };
        let l = Listening::over(Target::Everything, options, Box::new(move || Ok(Box::new(Quick(Tape { at: 0, seconds, stays: true, deaf: usize::MAX / RATE as usize / 2 }, Instant::now())))), scribes).unwrap();
        *shared.lock().unwrap() = Some(l.shared.clone());
        l.read_along(true);
        let until = Instant::now() + Duration::from_secs(30);
        while l.seconds() < 39.9 {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut missed = missed.lock().unwrap().clone();
        missed.sort_by(f64::total_cmp);
        assert!(missed.len() > 5 && missed[missed.len() / 2] < 0.5, "seconds of sound that waited when a pass began: {missed:?}");
        assert!(l.late().is_some_and(|late| (2.0..15.0).contains(&late)), "{:?}", l.late());
    }

    #[test]
    fn without_a_recogniser_the_sound_is_still_measured() {
        let why = Readiness::Unavailable(meccha_voice::VoiceError::new(meccha_voice::ErrorKind::Internal, "no", "none"));
        let said = why.clone();
        let l = play(vec![0.3; 4], false, true, Box::new(move || Err(said)));
        let heard = all_of(&l);
        assert_eq!(heard.written, Written::Cannot(why));
        assert!(heard.sounds.unwrap().loudness().is_some());
        assert_eq!(heard.ended.as_deref(), Some("the tape is over"));
    }

    #[test]
    fn who_waits_for_words_learns_that_the_model_still_loads() {
        let (ready, waits) = std::sync::mpsc::channel::<()>();
        let slow: Scribes = Box::new(move || {
            let _ = waits.recv();
            scribe()()
        });
        let l = play(vec![0.11, 0.0, 0.0], true, true, slow);
        let early = l.heard(Duration::from_millis(100), &AtomicBool::new(false));
        assert!(early.loading.is_some() && l.loading().is_some() && early.lines.is_empty());
        drop(ready);
        let mut lines = early.lines;
        let until = Instant::now() + Duration::from_secs(20);
        while lines.is_empty() && Instant::now() < until {
            lines = l.heard(Duration::from_secs(1), &AtomicBool::new(false)).lines;
        }
        assert_eq!(lines.first().map(|l| l.text.as_str()), Some("word11."), "what was said meanwhile is kept");
        assert_eq!(l.loading(), None);
    }

    #[test]
    fn a_source_that_cannot_open_is_an_error_and_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept.wav");
        let options = Options { words: false, keep: Some(path.clone()), scratch: dir.path().into() };
        let e = Listening::over(Target::Everything, options, Box::new(|| Err("no sound here".into())), scribe()).err();
        assert_eq!(e.as_deref(), Some("no sound here"));
        assert!(!path.exists());
    }

    /// Says when it is closed.
    struct Closes(Tape, std::sync::mpsc::Sender<()>);

    impl Played for Closes {
        fn read(&mut self) -> Result<Vec<f32>> {
            self.0.read()
        }
    }

    impl Drop for Closes {
        fn drop(&mut self) {
            let _ = self.1.send(());
        }
    }

    type Answer = std::sync::mpsc::Sender<Result<()>>;

    /// A system that opens nothing before it has an answer, as macOS while
    /// its question stands; the answer, and word of the closing.
    fn hangs(keep: Option<PathBuf>) -> (Listening, Answer, std::sync::mpsc::Receiver<()>) {
        let ((answer, asked), (closes, closed), (gives, given)) = (std::sync::mpsc::channel::<Result<()>>(), std::sync::mpsc::channel(), std::sync::mpsc::channel());
        let options = Options { words: true, keep, scratch: std::env::temp_dir() };
        let opens: Opens = Box::new(move || {
            asked.recv().unwrap_or_else(|_| Err("nobody answered".into()))?;
            Ok(Box::new(Closes(Tape { at: 0, seconds: vec![0.3; 4], stays: true, deaf: usize::MAX / RATE as usize / 2 }, closes)))
        });
        // On a thread of its own, or this test would hang with it.
        std::thread::spawn(move || gives.send(Listening::over(Target::Everything, options, opens, scribe())));
        let l = given.recv_timeout(SOON + Duration::from_secs(5)).expect("the start holds whoever asked for it").unwrap();
        (l, answer, closed)
    }

    const LONG: Duration = Duration::from_secs(10);

    #[test]
    fn a_start_that_hangs_holds_nobody_and_begins_by_itself() {
        let (l, answer, _closed) = hangs(None);
        assert!(l.waits() && l.is_on());
        let asked = Instant::now();
        assert_eq!(l.heard(LONG, &AtomicBool::new(false)).to, 0.0);
        assert!(asked.elapsed() < Duration::from_secs(1), "there is nothing to wait for yet");
        let (says, said) = std::sync::mpsc::channel();
        assert!(l.then(Box::new(move |how| drop(says.send(how)))));
        answer.send(Ok(())).unwrap();
        assert_eq!(said.recv_timeout(LONG).unwrap(), Ok(()));
        assert!(l.until_open(LONG) && !l.waits());
        let until = Instant::now() + LONG;
        while l.seconds() < 4.0 && Instant::now() < until {
            l.stir(Duration::from_millis(20));
        }
        let heard = l.heard(LONG, &AtomicBool::new(false));
        assert!(!heard.lines.is_empty() || !heard.unfinished.is_empty(), "words are written as ever");
        assert!(!l.then(Box::new(|_| ())), "it waits no more");
    }

    #[test]
    fn a_start_that_hangs_is_ended_at_once_and_closed_when_it_comes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept.wav");
        let (l, answer, closed) = hangs(Some(path.clone()));
        let (says, said) = std::sync::mpsc::channel();
        assert!(l.then(Box::new(move |how| drop(says.send(how)))));
        let asked = Instant::now();
        l.close();
        assert!(asked.elapsed() < Duration::from_millis(500), "ended after {:?}", asked.elapsed());
        assert!(!l.is_on() && !l.waits() && !path.exists());
        answer.send(Ok(())).unwrap();
        closed.recv_timeout(LONG).expect("what came late stays open");
        assert_eq!(l.seconds(), 0.0);
        assert!(said.try_recv().is_err(), "nobody is told of a beginning after the end");
    }

    #[test]
    fn a_start_that_hangs_and_fails_says_why() {
        let (l, answer, _closed) = hangs(None);
        let (says, said) = std::sync::mpsc::channel();
        assert!(l.then(Box::new(move |how| drop(says.send(how)))));
        answer.send(Err("refused".into())).unwrap();
        assert_eq!(said.recv_timeout(LONG).unwrap(), Err("refused".to_string()));
        assert!(!l.is_on());
        assert_eq!(l.heard(LONG, &AtomicBool::new(false)).ended.as_deref(), Some("refused"));
    }

    #[cfg(target_os = "linux")]
    fn memory() -> usize {
        let text = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = text.lines().find_map(|l| l.strip_prefix("VmRSS:")).unwrap();
        line.trim().trim_end_matches(" kB").trim().parse::<usize>().unwrap() / 1024
    }

    /// A lecture of an hour, played as fast as the machine goes, asked for
    /// only at its end: every word is there, and the memory stays small.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_hour_costs_time_and_not_memory() {
        // A word every third second.
        let tape: Vec<f32> = (0..3600).map(|s| if s % 3 == 1 { 0.05 + (s % 90) as f32 / 100.0 } else { 0.0 }).collect();
        let before = memory();
        let l = play(tape, false, true, scribe());
        let mut most = 0;
        while l.is_on() {
            most = most.max(memory());
            std::thread::sleep(Duration::from_millis(20));
        }
        let heard = l.heard(Duration::from_secs(600), &AtomicBool::new(false));
        most = most.max(memory());
        assert!((heard.to - 3600.0).abs() < 0.1);
        assert_eq!(heard.lines.len(), 1200);
        assert!(heard.lines.iter().enumerate().all(|(n, l)| (l.at - (n as f64 * 3.0 + 1.0)).abs() < 0.2), "each at its time");
        assert!((59..=61).contains(&heard.briefs.len()));
        println!("an hour of sound: {} MB more at most", most.saturating_sub(before));
        assert!(most < before + 120, "{before} MB before, {most} MB at most");
    }
}
