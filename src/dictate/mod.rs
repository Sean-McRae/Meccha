//! Talking to Meccha: one dictation in one text field, from the key that
//! opens the microphone to the words standing in the draft.
//!
//! The engine (`crate::voice`) records and recognizes; this module decides
//! what keys mean while it does, what is on screen, and how the words join
//! what was typed. Every text field works the same way: it keeps an
//! `Option<Dictation>` next to its [`LineEditor`], hands each key to
//! [`feed`] first, calls [`tick`] a few times a second, and draws
//! [`Dictation::shown`] and [`Dictation::rows`] while one is running.
//!
//! The rules, the same everywhere:
//! - `ctrl+t` starts and finishes. Held down, letting go finishes: the
//!   terminal reports the release, or the key stops repeating.
//! - Enter finishes too, and never sends or answers in the same press.
//! - Esc and Ctrl+C cancel; the words so far are one `ctrl+y` away.
//! - Any other key takes over: the words land first, then the key does
//!   what it always does, in the order pressed.

mod demo;
pub(crate) mod status;
pub(crate) mod vocabulary;
mod wave;
pub(crate) use wave::blocks;
pub(crate) mod words;

use crate::input::{Key, LineEditor};
use crate::theme;
use crate::voice::{self, Event, Listen, LiveText, Notice, Readiness, Session, State, Voice, VoiceError};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use wave::Wave;
use words::{Look, Shown};

/// The key that starts and finishes: Ctrl + this letter.
pub(crate) const TALK: char = 't';
/// How often a field ticks and redraws while a dictation runs.
pub(crate) const FRAME: Duration = Duration::from_millis(50);
/// Listening with nobody speaking ends after this long.
pub(crate) const SILENCE: Duration = Duration::from_secs(60);
/// A key let go sooner than this was tapped, not held.
const HELD: Duration = Duration::from_millis(400);
/// A held key repeats at least this fast (terminals that cannot tell a
/// repeat from a press send the same byte again).
const REPEAT: Duration = Duration::from_millis(150);
/// The longest a system waits before a held key starts repeating.
const REPEAT_DELAY: Duration = Duration::from_millis(1200);
/// Once repeating, a gap longer than this means the key was let go. Long
/// enough for a slow connection to deliver the next repeat.
const LET_GO: Duration = Duration::from_millis(500);
/// "Hearing you" outlasts the breaths between words.
const HEARING: Duration = Duration::from_millis(500);
/// Words the engine was less sure of than this are marked.
const DOUBT_BELOW: f32 = 0.5;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

// ── Settings ────────────────────────────────────────────────────────────────

/// `voice` in the user's config file (never a project's).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    /// The person has set voice up with `/voice`: only then does `ctrl+t`
    /// do anything.
    pub on: bool,
    pub microphone: Option<String>,
    pub language: Option<String>,
    /// Send when finished instead of leaving the words in the prompt.
    pub send: bool,
    /// The moving waveform.
    pub animation: bool,
    /// They were asked once whether Meccha's own voice should be downloaded.
    pub asked_voice: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { on: false, microphone: None, language: None, send: false, animation: true, asked_voice: false }
    }
}

impl Settings {
    pub(crate) fn from_config(config: &crate::config::AppConfigFile) -> Self {
        let value = config.voice.clone().unwrap_or_default();
        let flag = |key: &str, default: bool| value.get(key).and_then(|v| v.as_bool()).unwrap_or(default);
        let text = |key: &str| value.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let base = Self::default();
        Self {
            on: flag("on", base.on),
            microphone: text("microphone"),
            language: text("language"),
            send: flag("send", base.send),
            animation: flag("animation", base.animation),
            asked_voice: flag("asked_voice", base.asked_voice),
        }
    }
}

static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);

pub(crate) fn settings() -> Settings {
    lock(&SETTINGS).clone().unwrap_or_default()
}

/// Read the settings at the start of an interactive session, and load the
/// model early for someone who talks to Meccha these days: not for those
/// who never set voice up, nor for those who tried it once.
pub(crate) fn configure(config: &crate::config::AppConfigFile) {
    let settings = Settings::from_config(config);
    let on = settings.on;
    *lock(&SETTINGS) = Some(settings);
    if on && used_lately() {
        engine().warm_up();
    }
}

/// Change one setting, here and in the config file (`Null` removes it).
/// Keys this version does not know are kept.
pub(crate) fn save(key: &str, value: serde_json::Value) -> anyhow::Result<()> {
    let mut saved = Settings::default();
    crate::config::update_app_config(|config| {
        let mut map = config.voice.as_ref().and_then(|v| v.as_object()).cloned().unwrap_or_default();
        if value.is_null() {
            map.remove(key);
        } else {
            map.insert(key.to_string(), value);
        }
        config.voice = Some(serde_json::Value::Object(map));
        saved = Settings::from_config(config);
    })?;
    *lock(&SETTINGS) = Some(saved);
    Ok(())
}

fn used_file() -> std::path::PathBuf {
    crate::config::config_dir().join("voice-used")
}

/// They talk to Meccha these days.
pub(crate) fn note_use() {
    let _ = std::fs::write(used_file(), "");
}

/// How to listen to this person.
pub(crate) fn listen(settings: &Settings) -> Listen {
    Listen { microphone: settings.microphone.clone(), language: settings.language.clone(), vocabulary: vocabulary::terms(), stop_after_silence: None, goes_on: None, played: None, own: None, room: None }
}

/// Where in `text` the words stand that the engine was unsure of, counted as
/// JavaScript counts.
pub(crate) fn doubts(text: &str, words: &[voice::Word]) -> Vec<[usize; 2]> {
    let count = |to: usize| text[..to].encode_utf16().count();
    words::doubtful(text, words, DOUBT_BELOW).into_iter().map(|range| [count(range.start), count(range.end)]).collect()
}

fn used_lately() -> bool {
    const LATELY: Duration = Duration::from_secs(7 * 24 * 3600);
    std::fs::metadata(used_file())
        .and_then(|m| m.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|ago| ago < LATELY)
}

// ── Engine ──────────────────────────────────────────────────────────────────

static ENGINE: OnceLock<Mutex<Voice>> = OnceLock::new();

pub(crate) fn engine() -> Voice {
    lock(ENGINE.get_or_init(|| Mutex::new(demo::from_env().unwrap_or_default()))).clone()
}

/// The model has been downloaded. The scripted engine of a debug build
/// always says it still needs one, so it is swapped for a ready one.
pub(crate) fn downloaded() {
    if let Some(ready) = demo::downloaded() {
        *lock(ENGINE.get_or_init(|| Mutex::new(Voice::default()))) = ready;
    }
}

// ── What is left to say once a dictation is over ────────────────────────────

/// One line under a field after its dictation, until its text changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Note {
    pub text: String,
    pub hex: &'static str,
    /// It says that the words are in the field.
    pub landed: bool,
}

impl Note {
    fn quiet(text: impl Into<String>) -> Self {
        Self { text: text.into(), hex: theme::MUTED, landed: false }
    }

    /// `✓ 10 words`.
    fn landed(words: &str) -> Self {
        let count = words.split_whitespace().count();
        Self { landed: true, ..Self::quiet(format!("✓ {count} word{}", if count == 1 { "" } else { "s" })) }
    }

    fn problem(error: &VoiceError) -> Self {
        Self { text: error.to_string(), hex: theme::ERROR, landed: false }
    }
}

static NOTE: Mutex<Option<(Note, String)>> = Mutex::new(None);

fn post(note: Option<Note>, field: &str) {
    *lock(&NOTE) = note.map(|note| (note, field.to_string()));
}

/// The note for a field that reads `text`.
pub(crate) fn note(text: &str) -> Option<Note> {
    lock(&NOTE).as_ref().filter(|(_, field)| field == text).map(|(note, _)| note.clone())
}

/// The person has read it and moved on.
pub(crate) fn clear_note() {
    *lock(&NOTE) = None;
}

/// What the last cancelled dictation had heard, for `ctrl+y` in whichever
/// field the person is in by then.
static CUT: Mutex<Option<String>> = Mutex::new(None);

/// Spaced to fit between `before` and `after`.
pub(crate) fn cut_words(before: &str, after: &str) -> Option<String> {
    lock(&CUT).as_ref().map(|cut| words::joined(before, cut, after))
}

/// Something newer was cut.
pub(crate) fn forget_cut() {
    *lock(&CUT) = None;
}

// ── Whether one is running, and who waits for it ────────────────────────────

static RUNNING: AtomicUsize = AtomicUsize::new(0);
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// A dictation is running in some field of this terminal.
pub(crate) fn running() -> bool {
    RUNNING.load(Ordering::SeqCst) > 0
}

/// Hold a dialog back until the person has finished speaking and has sent
/// what they said, or left it alone for a while. It would take the screen
/// and the keyboard mid-sentence, and the Enter that sends the words would
/// answer it. The row under the field says that something is waiting.
pub(crate) fn wait_until_finished() {
    let busy = || running() || lock(&REVIEW).is_some_and(|until| Instant::now() < until);
    if busy() {
        WAITING.fetch_add(1, Ordering::SeqCst);
        while busy() {
            std::thread::sleep(Duration::from_millis(20));
        }
        WAITING.fetch_sub(1, Ordering::SeqCst);
        *lock(&HELD_BACK) = Some(Instant::now());
    }
    *lock(&TAKING) = Some(Instant::now());
}

/// Until when words that just landed are taken to be under review.
static REVIEW: Mutex<Option<Instant>> = Mutex::new(None);
/// When a dialog that had to wait was let go.
static HELD_BACK: Mutex<Option<Instant>> = Mutex::new(None);

/// Long enough to read the words back: three seconds, and one for every
/// four words.
fn time_to_review(words: &str) -> Duration {
    let count = words.split_whitespace().count().max(theme::str_width(words) / 6) as u64;
    Duration::from_millis((3000 + 250 * count).min(20_000))
}

/// How a key moves the end of a review: sending or dropping the text ends
/// it, any other key shows that the person is still at it.
fn review_after(until: Option<Instant>, key: &Key, now: Instant) -> Option<Instant> {
    let until = until.filter(|until| now < *until)?;
    match key {
        Key::Enter | Key::Esc | Key::Ctrl('c') => None,
        _ => Some(until.max(now + Duration::from_secs(3))),
    }
}

/// Every key a person presses comes by here.
pub(crate) fn note_key(key: &Key) {
    let mut review = lock(&REVIEW);
    *review = review_after(*review, key, Instant::now());
}

/// A message was sent: nothing is under review.
pub(crate) fn reviewed() {
    *lock(&REVIEW) = None;
}

/// A dialog that waited for someone's words opens where they were just
/// reading them, so an Enter needs longer to be meant for it.
pub(crate) fn dialog_waited() -> bool {
    lock(&HELD_BACK).is_some_and(|at| at.elapsed() < Duration::from_secs(2))
}

/// When a dialog last asked for the screen, and how long it takes to get
/// it: no dictation starts under it meanwhile.
static TAKING: Mutex<Option<Instant>> = Mutex::new(None);
const TAKEOVER: Duration = Duration::from_millis(400);

// ── Key releases ────────────────────────────────────────────────────────────

/// The kitty keyboard protocol is on (asked for only while a dictation
/// runs, so the rest of Meccha keeps the keys it knows).
static KEYS_ON: AtomicBool = AtomicBool::new(false);
/// The terminal answered that it reports releases.
static RELEASES: AtomicBool = AtomicBool::new(false);

/// Everything on: releases are reported for all keys (a chord's letter is
/// often let go after Ctrl, as an ordinary key), with the text each types
/// and its place on the base layout. Terminals without the protocol ignore
/// both sequences.
const KEYS_PUSH: &str = "\x1b[>31u\x1b[?u";
const KEYS_POP: &str = "\x1b[<u";

/// The terminal's answer to `CSI ? u`.
pub(crate) fn keyboard_flags(flags: u32) {
    RELEASES.store(flags & 2 != 0, Ordering::SeqCst);
}

/// What to write when the terminal is handed back in a hurry.
pub(crate) fn keys_off_sequence() -> &'static str {
    if KEYS_ON.swap(false, Ordering::SeqCst) {
        KEYS_POP
    } else {
        ""
    }
}

// ── One dictation ───────────────────────────────────────────────────────────

/// The key that started it, while it may still be held down.
#[derive(Clone, Copy, Debug)]
struct Press {
    at: Instant,
    last: Instant,
    repeating: bool,
    released: bool,
    /// A second press this soon may be the first repeat of a held key: act
    /// on it only if no other follows at once.
    settle: Option<Instant>,
}

pub(crate) struct Dictation {
    session: Session,
    state: State,
    live: LiveText,
    /// Something has been said, whether or not its words are here yet.
    heard: bool,
    notice: Option<Notice>,
    wave: Wave,
    /// When the microphone opened.
    since: Option<Instant>,
    /// When speech was last heard (or the microphone opened).
    spoke: Instant,
    press: Option<Press>,
    /// The end has been asked for.
    finishing: bool,
    /// Since when the last words are being worked out.
    finishing_since: Option<Instant>,
    /// Keys pressed since, for after the words.
    keys: Vec<Key>,
    note: Option<Note>,
    settings: Settings,
    /// Counted in [`RUNNING`], with key releases asked for.
    global: bool,
    /// The most rows the draft has taken: revised words may be shorter for
    /// a moment, and the prompt must not bounce. Kept with the width it
    /// was counted at.
    rows: std::cell::Cell<(usize, usize)>,
}

/// How a dictation ended.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Landing {
    pub words: String,
    /// Byte ranges of `words` the engine was unsure about.
    pub doubts: Vec<std::ops::Range<usize>>,
    /// Words dropped by a cancel, for `ctrl+y`.
    pub cut: Option<String>,
    pub keys: Vec<Key>,
    pub finished: bool,
    pub note: Option<Note>,
}

enum Reply {
    Used,
    Pass,
    End(Landing),
}

impl Dictation {
    /// Open the microphone. `Err` is what to tell the person instead.
    fn start(pressed: bool, now: Instant) -> Result<Dictation, Note> {
        let engine = engine();
        match engine.readiness() {
            Readiness::Ready => {}
            Readiness::NeedsModel(_) => return Err(Note::quiet("Voice needs its speech model · /voice to download it")),
            Readiness::Unavailable(error) => return Err(Note::problem(&error)),
        }
        let settings = settings();
        let mut dictation = Self::with(engine.start(listen(&settings)), settings, pressed, now);
        dictation.global = true;
        RUNNING.fetch_add(1, Ordering::SeqCst);
        clear_note();
        if !KEYS_ON.swap(true, Ordering::SeqCst) {
            crate::input::write_stdout_raw(KEYS_PUSH);
        }
        std::thread::spawn(note_use);
        Ok(dictation)
    }

    fn with(session: Session, settings: Settings, pressed: bool, now: Instant) -> Dictation {
        Dictation {
            session,
            state: State::Preparing,
            live: LiveText::default(),
            heard: false,
            notice: None,
            wave: Wave::default(),
            since: None,
            spoke: now,
            press: pressed.then_some(Press { at: now, last: now, repeating: false, released: false, settle: None }),
            finishing: false,
            finishing_since: None,
            keys: Vec::new(),
            note: None,
            settings,
            global: false,
            rows: std::cell::Cell::new((0, 0)),
        }
    }

    /// One that plays `script`, for the tests of the fields that hold it.
    #[cfg(test)]
    pub(crate) fn scripted(script: voice::script::Script) -> Dictation {
        Self::with(Voice::scripted(script).start(Listen::default()), Settings::default(), true, Instant::now())
    }

    /// The microphone is open. Follows what the engine reports, never what
    /// was asked of it, so the screen cannot say closed too early.
    pub(crate) fn open(&self) -> bool {
        matches!(self.state, State::Listening | State::Speech)
    }

    fn finish(&mut self) {
        if !self.finishing {
            self.finishing = true;
            self.session.stop();
        }
    }

    /// End now. The words so far are kept for `ctrl+y`.
    fn cancel(&mut self) -> Landing {
        self.session.cancel();
        let words = self.live.text().trim().to_string();
        let note = if words.is_empty() { Note::quiet("Voice cancelled") } else { Note::quiet("Voice cancelled · ctrl+y puts the words back") };
        Landing { cut: (!words.is_empty()).then_some(words), keys: std::mem::take(&mut self.keys), note: Some(note), ..Landing::default() }
    }

    fn key(&mut self, key: &Key, now: Instant) -> Reply {
        match key {
            Key::Ctrl(TALK) => {
                self.talk_key(now);
                Reply::Used
            }
            Key::Release(_) => {
                if let Some(press) = self.press.as_mut().filter(|p| !p.released) {
                    press.released = true;
                    if now.duration_since(press.at) >= HELD {
                        self.finish();
                    }
                }
                Reply::Used
            }
            Key::Esc | Key::Ctrl('c') => Reply::End(self.cancel()),
            Key::Enter => {
                self.finish();
                Reply::Used
            }
            // These say nothing about the text.
            Key::BackTab | Key::Unknown | Key::CursorPos { .. } | Key::Mouse { .. } => Reply::Pass,
            // Nothing said yet: nothing to wait for.
            other if !self.heard && !self.finishing => {
                let mut end = self.cancel();
                end.note = None;
                end.keys.push(other.clone());
                Reply::End(end)
            }
            other => {
                self.keys.push(other.clone());
                self.finish();
                Reply::Used
            }
        }
    }

    /// `ctrl+t` while a dictation runs: a second press finishes. A key held
    /// down in a terminal that cannot report releases arrives as more
    /// presses, which must not switch the microphone off and on.
    fn talk_key(&mut self, now: Instant) {
        let Some(press) = self.press.as_mut() else {
            self.press = Some(Press { at: now, last: now, repeating: false, released: true, settle: None });
            return self.finish();
        };
        let gap = now.duration_since(press.last);
        press.last = now;
        if self.finishing || press.released {
            return self.finish();
        }
        if (press.repeating && gap < LET_GO) || gap < REPEAT {
            press.repeating = true;
            press.settle = None;
        } else if !press.repeating && now.duration_since(press.at) < REPEAT_DELAY {
            press.settle = Some(now + REPEAT);
        } else {
            press.released = true;
            self.finish();
        }
    }

    /// Take in what the engine has reported since. `Some` once it is over.
    fn tick(&mut self, now: Instant) -> Option<Landing> {
        use futures_util::FutureExt as _;
        while let Some(event) = self.session.next().now_or_never() {
            match event {
                Some(Event::State(state)) => {
                    if self.open_in(state) && self.since.is_none() {
                        self.since = Some(now);
                        self.spoke = now;
                    }
                    if state == State::Finishing {
                        self.finishing_since.get_or_insert(now);
                    }
                    self.heard |= state == State::Speech;
                    self.state = state;
                }
                Some(Event::Text(live)) => {
                    self.heard |= !live.text().trim().is_empty();
                    self.live = live;
                    self.spoke = now;
                }
                Some(Event::Notice(notice)) => self.notice = notice,
                // Only a conversation goes on after one.
                Some(Event::SoFar(_) | Event::Said(..) | Event::CutsIn(_) | Event::Deaf(_)) => {}
                Some(Event::Final(transcript)) => return Some(self.landed(transcript)),
                Some(Event::Cancelled) => return Some(self.cancel()),
                Some(Event::Failed(failure)) => {
                    let text = if failure.text.trim().is_empty() { self.live.text() } else { failure.text };
                    return Some(self.failed(&failure.error, text));
                }
                // The engine's thread is gone without a last word.
                None => {
                    let error = VoiceError::new(voice::ErrorKind::Internal, "Voice stopped unexpectedly", "ctrl+t to start again");
                    let text = self.live.text();
                    return Some(self.failed(&error, text));
                }
            }
        }
        self.wave.read(&self.session);
        if self.state == State::Speech {
            self.spoke = now;
        }
        let tapped = self.press.and_then(|p| p.settle).is_some_and(|at| now >= at);
        let let_go = self.press.is_some_and(|p| p.repeating && !p.released && now.duration_since(p.last) >= LET_GO);
        if tapped || let_go {
            if let Some(press) = &mut self.press {
                press.released = true;
            }
            self.finish();
        }
        if self.open() && !self.finishing && now.duration_since(self.spoke) >= SILENCE {
            self.note = Some(Note::quiet("Stopped listening after a minute of silence"));
            self.finish();
        }
        None
    }

    fn open_in(&self, state: State) -> bool {
        matches!(state, State::Listening | State::Speech)
    }

    fn landed(&mut self, transcript: voice::Transcript) -> Landing {
        let text = transcript.text.trim();
        // The last pass found nothing where the live view had words: keep
        // what the person saw.
        let (words, doubts) = if text.is_empty() {
            (self.live.text().trim().to_string(), Vec::new())
        } else {
            (text.to_string(), words::doubtful(text, &transcript.words, DOUBT_BELOW))
        };
        let note = self.note.take().or_else(|| words.is_empty().then(|| Note::quiet("Heard nothing · /voice settings to choose a microphone")));
        Landing { words, doubts, cut: None, keys: std::mem::take(&mut self.keys), finished: true, note }
    }

    fn failed(&mut self, error: &VoiceError, text: String) -> Landing {
        Landing { words: text.trim().to_string(), keys: std::mem::take(&mut self.keys), note: Some(Note::problem(error)), ..Landing::default() }
    }

    /// What the field reads now: its text with the live words at the cursor
    /// and the keys that wait for them already applied.
    pub(crate) fn shown(&self, editor: &LineEditor) -> Shown {
        let mut shown = Shown::of(editor);
        let words = self.live.text();
        let lead = words.len() - words.trim_start().len();
        let words = words.trim();
        if words.is_empty() && self.keys.is_empty() {
            return shown;
        }
        let mut draft = LineEditor::default();
        draft.multiline = editor.multiline;
        draft.set(editor.text.clone());
        draft.cursor = editor.cursor;
        let at = draft.cursor + words::insert(&mut draft, words);
        let settled = self.live.settled.len().saturating_sub(lead).min(words.len());
        let mut changing = words::Doubts::default();
        changing.mark(&draft.text, [at + settled..at + words.len()]);
        if !words.is_empty() && self.keys.first().is_some_and(|key| words::space_before(&draft.text[..draft.cursor], key)) {
            draft.insert_text(" ");
        }
        for key in &self.keys {
            match key {
                Key::Paste(text) => draft.insert_text(text),
                key => drop(draft.apply(key)),
            }
        }
        changing.follow(&draft.text);
        shown.marks = changing.ranges().iter().map(|r| (r.clone(), Look::Changing)).collect();
        shown.cursor = draft.cursor;
        shown.text = draft.text;
        shown
    }

    /// At least as many rows as the draft has taken before at this width.
    pub(crate) fn steady_rows(&self, rows: usize, width: usize) -> usize {
        let (at, most) = self.rows.get();
        let rows = if at == width { most.max(rows) } else { rows };
        self.rows.set((width, rows));
        rows
    }

    /// The live words, for a field that is closed from outside.
    pub(crate) fn words_so_far(&self) -> String {
        self.live.text().trim().to_string()
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        if self.global {
            let off = keys_off_sequence();
            if !off.is_empty() {
                crate::input::write_stdout_raw(off);
            }
            RUNNING.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

// ── A text field's side ─────────────────────────────────────────────────────

/// A dictation that is over, its words already in the field.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Ended {
    /// Keys to handle now, as if just pressed.
    pub keys: Vec<Key>,
    /// The person chose to send as soon as they finish, and nothing in the
    /// words needs a look first.
    pub send: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Fed {
    /// The key is not voice's: handle it.
    Pass,
    Used,
    Ended(Ended),
}

/// The last `ctrl+t` of the dictation before: a key still held down goes on
/// repeating and must not start the next one.
static STOPPED: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn may_start(now: Instant) -> bool {
    // A dialog is about to take the screen from this field.
    if lock(&TAKING).is_some_and(|at| now.duration_since(at) < TAKEOVER) {
        return false;
    }
    let mut stopped = lock(&STOPPED);
    match *stopped {
        Some(at) if now.duration_since(at) < REPEAT * 2 => {
            *stopped = Some(now);
            false
        }
        _ => {
            *stopped = None;
            true
        }
    }
}

/// Offer a key to the field's dictation, or start one with `ctrl+t`.
pub(crate) fn feed(slot: &mut Option<Dictation>, key: &Key, editor: &mut LineEditor) -> Fed {
    let now = Instant::now();
    match slot {
        Some(dictation) => match dictation.key(key, now) {
            Reply::Pass => Fed::Pass,
            Reply::Used => Fed::Used,
            Reply::End(landing) => Fed::Ended(end(slot, landing, editor)),
        },
        None if *key == Key::Ctrl(TALK) => {
            // Another Meccha window (the desktop Chat view) may have turned
            // voice on since this prompt opened.
            refresh_settings();
            if settings().on {
                if may_start(now) {
                    begin(slot, editor, true);
                }
                Fed::Used
            } else {
                Fed::Pass
            }
        }
        None => match key {
            Key::Release(_) => Fed::Used,
            _ => Fed::Pass,
        },
    }
}

/// Read the voice settings again from the person's own config, without
/// loading anything. One-shot CLI commands and already-open prompts use it
/// so a change made in the desktop client takes effect.
pub(crate) fn reload_settings() {
    if let Ok(config) = crate::config::load_app_config() {
        *lock(&SETTINGS) = Some(Settings::from_config(&config));
    }
}

/// Read the voice switch again from the person's own config, so a change made
/// in the desktop client reaches a terminal that was already open.
fn refresh_settings() {
    #[cfg(test)]
    {
        return;
    }
    #[cfg(not(test))]
    reload_settings();
}

/// Start a dictation in a field, or say under it why not.
pub(crate) fn begin(slot: &mut Option<Dictation>, editor: &LineEditor, pressed: bool) {
    // Voice mode has the microphone.
    if crate::voice_mode::on() {
        return;
    }
    match Dictation::start(pressed, Instant::now()) {
        Ok(dictation) => *slot = Some(dictation),
        Err(note) => post(Some(note), &editor.text),
    }
}

/// Move the field's dictation on; `Some` once its words are in the field.
pub(crate) fn tick(slot: &mut Option<Dictation>, editor: &mut LineEditor) -> Option<Ended> {
    let now = Instant::now();
    let landing = slot.as_mut()?.tick(now)?;
    Some(end(slot, landing, editor))
}

fn end(slot: &mut Option<Dictation>, landing: Landing, editor: &mut LineEditor) -> Ended {
    if let Some(cut) = &landing.cut {
        *lock(&CUT) = Some(cut.clone());
    }
    let dictation = slot.take();
    let wants_send = dictation.as_ref().is_some_and(|d| d.settings.send);
    *lock(&STOPPED) = dictation.as_ref().and_then(|d| d.press).map(|press| press.last);
    // Before the dictation counts as over: a dialog may be waiting for that.
    let review = dictation.as_ref().is_some_and(|d| d.global) && !landing.words.is_empty();
    if review {
        *lock(&REVIEW) = Some(Instant::now() + time_to_review(&landing.words));
    }
    drop(dictation);
    let ended = land(landing, editor, wants_send);
    if ended.send {
        reviewed();
    }
    ended
}

/// Put the words where the cursor is, and the note under the field.
fn land(landing: Landing, editor: &mut LineEditor, wants_send: bool) -> Ended {
    if let Some(cut) = landing.cut {
        let (before, after) = editor.text.split_at(editor.cursor);
        let cut = words::joined(before, &cut, after);
        editor.keep_cut(cut);
    }
    let sure = landing.doubts.is_empty();
    if !landing.words.is_empty() {
        let at = editor.cursor;
        let lead = words::insert(editor, &landing.words);
        let text = editor.text.clone();
        editor.doubts.mark(&text, landing.doubts.iter().map(|r| at + lead + r.start..at + lead + r.end));
        if landing.keys.first().is_some_and(|key| words::space_before(&editor.text[..editor.cursor], key)) {
            editor.insert_text(" ");
        }
    }
    // A command or a shell line is never run by speech.
    let runs_something = editor.text.trim_start().starts_with(['!', '/', '#']);
    let send = wants_send && landing.finished && sure && !runs_something && landing.keys.is_empty() && landing.note.is_none() && !landing.words.is_empty();
    let note = landing.note.or_else(|| (sure && !send && !landing.words.is_empty()).then(|| Note::landed(&landing.words)));
    post(note, &editor.text);
    Ended { keys: landing.keys, send }
}

/// The note follows the field through keys that were waiting for the words.
pub(crate) fn note_follows(before: &str, after: &str) {
    if let Some((_, field)) = lock(&NOTE).as_mut().filter(|(_, field)| field == before) {
        *field = after.to_string();
    }
}

#[cfg(test)]
mod tests;
