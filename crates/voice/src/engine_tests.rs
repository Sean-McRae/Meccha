//! Whole sessions with a made-up microphone and a made-up model.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::capture::{Heard, Source};
use super::engine::{Detector, Engine, Parts, LOADS};
use super::error::{ErrorKind, VoiceError};
use super::live::Listener;
use super::model::Error;
use super::vad::FRAME;
use super::*;

/// One second of sound per item: the value is the number the model "hears".
#[derive(Clone)]
struct Fake {
    seconds: Vec<f32>,
    /// So many of them were said by now; the rest comes when this grows.
    upto: Arc<AtomicUsize>,
    /// The microphone breaks after this many seconds, once.
    breaks_after: Option<usize>,
    comes_back: bool,
    model_takes: Duration,
    model_fails: bool,
    model_panics: bool,
    pass_takes: Duration,
    open: Arc<AtomicBool>,
    opened: Arc<AtomicUsize>,
    played: Arc<Mutex<usize>>,
}

impl Default for Fake {
    fn default() -> Fake {
        Fake {
            seconds: vec![0.0, 0.1, 0.2, 0.0],
            upto: Arc::new(AtomicUsize::new(usize::MAX)),
            breaks_after: None,
            comes_back: false,
            model_takes: Duration::ZERO,
            model_fails: false,
            model_panics: false,
            pass_takes: Duration::ZERO,
            open: Arc::default(),
            opened: Arc::default(),
            played: Arc::default(),
        }
    }
}

struct Mic(Fake);

impl Drop for Mic {
    fn drop(&mut self) {
        self.0.open.store(false, SeqCst);
    }
}

fn unplugged() -> VoiceError {
    VoiceError::new(ErrorKind::MicrophoneGone, "The microphone is gone", "Plug it in")
}

impl Source for Mic {
    fn rate(&self) -> u32 {
        16_000
    }
    fn channels(&self) -> usize {
        1
    }
    fn name(&self) -> &str {
        "Fake"
    }
    fn read(&mut self) -> Result<Heard, VoiceError> {
        let mut played = self.0.played.lock().unwrap();
        let Some(value) = self.0.seconds.get(*played).filter(|_| *played < self.0.upto.load(SeqCst)) else {
            std::thread::sleep(Duration::from_millis(5));
            return Ok(Heard::Nothing);
        };
        *played += 1;
        if self.0.breaks_after.is_some_and(|n| *played > n) && self.0.opened.load(SeqCst) == 1 {
            *played -= 1;
            return Err(unplugged());
        }
        Ok(Heard::Sound(vec![*value; 16_000]))
    }
}

struct Values {
    panics: bool,
    takes: Duration,
}

impl Listener for Values {
    fn transcribe(&mut self, sound: &[f32], _: &[bool]) -> Result<Vec<Word>, Error> {
        assert!(!self.panics, "a made-up fault");
        std::thread::sleep(self.takes);
        let mut words: Vec<Word> = Vec::new();
        let mut last = 0.0;
        for frame in sound.chunks(FRAME) {
            if frame[0] != last && frame[0] != 0.0 {
                words.push(Word { text: format!(" {}", (frame[0] * 10.0).round()), confidence: Some(0.9) });
            }
            last = frame[0];
        }
        Ok(words)
    }
    /// Slow passes only happen at the end.
    fn live(&self) -> bool {
        self.takes.is_zero()
    }
}

impl Parts for Fake {
    fn readiness(&self) -> Readiness {
        Readiness::Ready
    }
    fn microphones(&self) -> Result<Vec<Microphone>, VoiceError> {
        Ok(Vec::new())
    }
    fn open(&self, _: Option<&str>) -> Result<Box<dyn Source>, VoiceError> {
        if self.opened.fetch_add(1, SeqCst) > 0 && !self.comes_back {
            return Err(unplugged());
        }
        self.open.store(true, SeqCst);
        Ok(Box::new(Mic(self.clone())))
    }
    fn detector(&self) -> Result<Detector, VoiceError> {
        Ok(Box::new(|frame| if frame[0] == 0.0 { 0.0 } else { 1.0 }))
    }
    fn listener(&self, _: &Listen) -> Result<Box<dyn Listener>, VoiceError> {
        std::thread::sleep(self.model_takes);
        if self.model_fails {
            return Err(VoiceError::new(ErrorKind::ModelDamaged, "The model is broken", "Download it again"));
        }
        Ok(Box::new(Values { panics: self.model_panics, takes: self.pass_takes }))
    }
    fn download(&self, _: &mut dyn FnMut(DownloadEvent) -> bool) {}
}

impl Fake {
    fn start(&self, options: Listen) -> Session {
        Voice { backend: Arc::new(Engine(self.clone())) }.start(options)
    }

    async fn all_played(&self) {
        while *self.played.lock().unwrap() < self.seconds.len() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

async fn rest(session: &mut Session) -> Vec<Event> {
    let mut events = Vec::new();
    while let Some(event) = session.next().await {
        events.push(event);
    }
    events
}

fn final_text(events: &[Event]) -> &str {
    match events.last() {
        Some(Event::Final(t)) => &t.text,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn words_said_while_the_model_loads_are_kept() {
    let fake = Fake { model_takes: Duration::from_millis(400), ..Fake::default() };
    let mut session = fake.start(Listen::default());
    fake.all_played().await;
    session.stop();
    let events = rest(&mut session).await;
    assert_eq!(final_text(&events), "1 2");
    assert!(matches!(events.last(), Some(Event::Final(t)) if t.recorded >= Duration::from_secs(4)));
    let states: Vec<State> = events.iter().filter_map(|e| if let Event::State(s) = e { Some(*s) } else { None }).collect();
    assert_eq!(states, [State::Preparing, State::Listening, State::Speech, State::Listening, State::Finishing]);
    assert_eq!(session.level_count(), 4 * LEVELS_PER_SECOND);
    assert!(!fake.open.load(SeqCst));
}

/// On a slow disk the first load took 39 s, and nothing said so.
#[tokio::test]
async fn a_model_that_takes_long_to_load_is_told_and_then_no_more() {
    let fake = Fake { model_takes: LOADS + Duration::from_millis(700), ..Fake::default() };
    let mut session = fake.start(Listen::default());
    let mut told = Vec::new();
    while told.len() < 2 {
        match session.next().await.unwrap() {
            Event::Notice(notice) => told.push(notice.map(|n| n.kind)),
            Event::Failed(failure) => panic!("{failure:?}"),
            _ => {}
        }
    }
    assert_eq!(told, [Some(NoticeKind::Loading), None]);
    session.stop();
    assert_eq!(final_text(&rest(&mut session).await), "1 2");
}

#[tokio::test]
async fn cancelling_closes_the_microphone_even_while_the_model_loads() {
    let fake = Fake { model_takes: Duration::from_millis(1500), ..Fake::default() };
    let mut session = fake.start(Listen::default());
    fake.all_played().await;
    let asked = Instant::now();
    session.cancel();
    assert_eq!(rest(&mut session).await.last(), Some(&Event::Cancelled));
    assert!(!fake.open.load(SeqCst));
    assert!(asked.elapsed() < Duration::from_millis(1400), "waited for the model");
}

#[tokio::test]
async fn cancelling_during_the_last_pass_still_ends_with_an_event() {
    let fake = Fake { pass_takes: Duration::from_millis(1500), ..Fake::default() };
    let mut session = fake.start(Listen::default());
    fake.all_played().await;
    session.stop();
    while session.next().await != Some(Event::State(State::Finishing)) {}
    let asked = Instant::now();
    session.cancel();
    assert_eq!(rest(&mut session).await, [Event::Cancelled]);
    assert!(asked.elapsed() < Duration::from_millis(1000), "waited for the pass");
}

#[tokio::test]
async fn a_text_on_its_way_when_cancelled_is_not_delivered() {
    let fake = Fake::default();
    let mut session = fake.start(Listen::default());
    fake.all_played().await;
    session.stop();
    // Long enough for the final text to be waiting.
    tokio::time::sleep(Duration::from_millis(600)).await;
    session.cancel();
    assert_eq!(rest(&mut session).await.last(), Some(&Event::Cancelled));
}

#[tokio::test]
async fn a_fault_in_the_model_closes_the_microphone_and_is_reported() {
    let fake = Fake { model_panics: true, ..Fake::default() };
    let events = rest(&mut fake.start(Listen::default())).await;
    assert!(matches!(events.last(), Some(Event::Failed(f)) if f.error.kind == ErrorKind::Internal), "{events:?}");
    assert!(!fake.open.load(SeqCst));
}

#[tokio::test]
async fn silence_after_speech_ends_the_session_when_asked_to() {
    let seconds = vec![0.0, 0.1, 0.0, 0.2, 0.0, 0.0, 0.0, 0.9];
    let fake = Fake { seconds, ..Fake::default() };
    let mut session = fake.start(Listen { stop_after_silence: Some(Duration::from_millis(2500)), ..Listen::default() });
    assert_eq!(final_text(&rest(&mut session).await), "1 2");
}

/// A conversation: each thing said comes by itself, and the microphone stays
/// open until somebody closes it.
///
/// The person goes on when they were heard, as a real one does. A microphone
/// that gives ten seconds at once gives one long sentence.
#[tokio::test]
async fn listening_goes_on_after_each_thing_said() {
    let fake = Fake { seconds: vec![0.0, 0.1, 0.0, 0.0, 0.0, 0.2, 0.3, 0.0, 0.0, 0.0], ..Fake::default() };
    // Up to one second of silence after the first words.
    fake.upto.store(3, SeqCst);
    let mut session = fake.start(Listen { goes_on: Some(|_| Duration::from_millis(1500)), ..Listen::default() });
    let (mut said, mut halts) = (Vec::new(), Vec::new());
    let hears = async {
        while said.len() < 2 {
            match session.next().await.expect("it ended") {
                Event::SoFar(text) => {
                    halts.push((said.len(), text));
                    fake.upto.fetch_add(2, SeqCst);
                }
                Event::Said(transcript, _) => {
                    said.push(transcript.text);
                    fake.upto.fetch_add(3, SeqCst);
                }
                Event::Final(_) | Event::Failed(_) | Event::Cancelled => panic!("it ended by itself"),
                _ => {}
            }
        }
    };
    let in_time = tokio::time::timeout(Duration::from_secs(30), hears).await.is_ok();
    assert!(in_time, "it stopped listening: said {said:?}, halts {halts:?}, {} seconds were read", fake.played.lock().unwrap());
    assert_eq!(said, ["1", "2 3"]);
    // Each was told once before it was known to be the end.
    assert_eq!(halts, [(0, "1".to_string()), (1, "2 3".to_string())]);
    fake.all_played().await;
    session.stop();
    assert_eq!(final_text(&rest(&mut session).await), "");
}

#[tokio::test]
async fn an_unplugged_microphone_is_replaced_and_no_word_is_lost() {
    let fake = Fake { seconds: vec![0.1, 0.2, 0.3, 0.0], breaks_after: Some(2), comes_back: true, ..Fake::default() };
    let mut session = fake.start(Listen::default());
    fake.all_played().await;
    session.stop();
    let events = rest(&mut session).await;
    assert_eq!(final_text(&events), "1 2 3");
    let told = |e: &Event| matches!(e, Event::Notice(Some(n)) if n.kind == NoticeKind::MicrophoneChanged);
    assert!(events.iter().any(told), "{events:?}");
}

#[tokio::test]
async fn a_microphone_gone_for_good_fails_with_the_text_so_far() {
    let fake = Fake { seconds: vec![0.1, 0.2, 0.3], breaks_after: Some(2), ..Fake::default() };
    let events = rest(&mut fake.start(Listen::default())).await;
    match events.last() {
        Some(Event::Failed(f)) => assert_eq!((f.error.kind, f.text.as_str()), (ErrorKind::MicrophoneGone, "1 2")),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_model_that_does_not_load_closes_the_microphone_first() {
    let fake = Fake { model_fails: true, ..Fake::default() };
    let events = rest(&mut fake.start(Listen::default())).await;
    assert!(matches!(events.last(), Some(Event::Failed(f)) if f.error.kind == ErrorKind::ModelDamaged), "{events:?}");
    assert!(!fake.open.load(SeqCst));
}

// ── What this computer plays ────────────────────────────────────────────

/// From when to when somebody or something sounds.
type Times = Vec<(Instant, Instant)>;

/// What the loudspeaker plays; [`Listen::played`] can carry nothing along.
static PLAYED: Mutex<Times> = Mutex::new(Vec::new());

fn sounds(times: &Times, at: Instant) -> bool {
    times.iter().any(|(from, to)| *from <= at && at < *to)
}

/// The next samples up to `now`, each by the time it is of.
fn samples(began: Instant, given: &mut u64, now: Instant, value: impl Fn(Instant) -> f32) -> Vec<f32> {
    let end = (now.saturating_duration_since(began).as_secs_f64() * 16_000.0) as u64;
    let sound = (*given..end.max(*given)).map(|n| value(began + Duration::from_secs_f64(n as f64 / 16_000.0))).collect();
    *given = end.max(*given);
    sound
}

/// The loudspeaker, for Meccha's own voice.
struct Loud(Instant);

impl play::Speaker for Loud {
    fn play(&mut self, sound: &[f32]) -> Result<(), VoiceError> {
        let now = Instant::now();
        let from = self.0.max(now);
        self.0 = from + Duration::from_secs_f64(sound.len() as f64 / 16_000.0);
        PLAYED.lock().unwrap().push((from, self.0));
        std::thread::sleep((self.0 - now).saturating_sub(Duration::from_millis(u64::from(play::AHEAD))));
        Ok(())
    }
    fn silence(&mut self) {
        self.0 = Instant::now();
        PLAYED.lock().unwrap().iter_mut().for_each(|(_, to)| *to = self.0.min(*to));
    }
}

/// Says everything in a second.
struct Second;

impl talk::mouth::Mouth for Second {
    fn say(&mut self, _: &str, _: &str, emit: talk::mouth::Emit) -> Result<(), VoiceError> {
        let _ = (0..50).all(|_| emit(16_000, &[0.3; 320]));
        Ok(())
    }
}

/// Hears what is played, a little late.
fn hears_what_is_played() -> Result<Box<dyn FnMut() -> Result<Vec<f32>, String>>, String> {
    let (began, mut given) = (Instant::now(), 0);
    Ok(Box::new(move || {
        std::thread::sleep(Duration::from_millis(10));
        let played = PLAYED.lock().unwrap().clone();
        let known = Instant::now() - Duration::from_millis(20);
        Ok(samples(began, &mut given, known, |at| if sounds(&played, at) { 0.3 } else { 0.0 }))
    }))
}

/// What a Mac gives that was not told to let Meccha hear.
fn hears_only_silence() -> Result<Box<dyn FnMut() -> Result<Vec<f32>, String>>, String> {
    Ok(Box::new(|| {
        std::thread::sleep(Duration::from_millis(10));
        Ok(vec![0.0; 160])
    }))
}

/// A room: what is played comes back to the microphone after `late`.
#[derive(Clone)]
struct Room {
    late: Duration,
    person: Arc<Mutex<Times>>,
}

struct InTheRoom {
    room: Room,
    began: Instant,
    given: u64,
}

impl Source for InTheRoom {
    fn rate(&self) -> u32 {
        16_000
    }
    fn channels(&self) -> usize {
        1
    }
    fn name(&self) -> &str {
        "Room"
    }
    fn read(&mut self) -> Result<Heard, VoiceError> {
        std::thread::sleep(Duration::from_millis(10));
        let (played, person, late) = (PLAYED.lock().unwrap().clone(), self.room.person.lock().unwrap().clone(), self.room.late);
        let value = |at: Instant| match () {
            _ if at.checked_sub(late).is_some_and(|at| sounds(&played, at)) => 0.3,
            _ if sounds(&person, at) => 0.5,
            _ => 0.0,
        };
        Ok(Heard::Sound(samples(self.began, &mut self.given, Instant::now(), value)))
    }
}

impl Parts for Room {
    fn readiness(&self) -> Readiness {
        Readiness::Ready
    }
    fn microphones(&self) -> Result<Vec<Microphone>, VoiceError> {
        Ok(Vec::new())
    }
    fn open(&self, _: Option<&str>) -> Result<Box<dyn Source>, VoiceError> {
        Ok(Box::new(InTheRoom { room: self.clone(), began: Instant::now(), given: 0 }))
    }
    fn detector(&self) -> Result<Detector, VoiceError> {
        Fake::default().detector()
    }
    fn listener(&self, _: &Listen) -> Result<Box<dyn Listener>, VoiceError> {
        Ok(Box::new(Values { panics: false, takes: Duration::ZERO }))
    }
    fn download(&self, _: &mut dyn FnMut(DownloadEvent) -> bool) {}
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Plays {
    /// Meccha's own answer, where it is not known what else is played.
    Own,
    /// The same where that is heard, and where the system gives only silence.
    OwnHeard,
    OwnNotHeard,
    Film,
    /// A film that begins while the person speaks.
    FilmOverThem,
}

/// Something is played for a second. Then the person speaks, after it is
/// over. What came of it.
async fn beside(what: Plays, late: u64) -> Vec<Event> {
    PLAYED.lock().unwrap().clear();
    let room = Room { late: Duration::from_millis(late), person: Arc::default() };
    let own = Arc::<talk::own_voice::OwnVoice>::default();
    let (tell, _told) = tokio::sync::mpsc::unbounded_channel();
    let says = talk::says::Says::new(Box::new(Second), Box::new(|_| Ok(Box::new(Loud(Instant::now())))), tell, own.clone());
    let played: Option<capture::echo::Played> = match what {
        Plays::Own => None,
        Plays::OwnNotHeard => Some(hears_only_silence),
        _ => Some(hears_what_is_played),
    };
    let mut session = Voice { backend: Arc::new(Engine(room.clone())) }.start(Listen { goes_on: Some(|_| Duration::from_millis(300)), played, own: Some(own), ..Listen::default() });
    let speaks = |millis| room.person.lock().unwrap().push((Instant::now(), Instant::now() + Duration::from_millis(millis)));
    let wait = |millis| tokio::time::sleep(Duration::from_millis(millis));
    wait(500).await;
    if what == Plays::FilmOverThem {
        speaks(800);
        wait(400).await;
    }
    match what {
        Plays::Own | Plays::OwnHeard | Plays::OwnNotHeard => says.say(1, "It is done.", "en"),
        _ => PLAYED.lock().unwrap().push((Instant::now(), Instant::now() + Duration::from_secs(1))),
    }
    wait(if what == Plays::FilmOverThem { 3000 } else { 2500 }).await;
    speaks(400);
    wait(1200).await;
    session.stop();
    rest(&mut session).await
}

/// Its own answer and a film come back through the microphone, soon or late:
/// never does anything come of it, and then the person is heard.
#[tokio::test]
async fn what_this_computer_plays_is_never_taken_for_the_person() {
    for (what, all) in [(Plays::Own, &[18, 93, 200][..]), (Plays::OwnHeard, &[93][..]), (Plays::OwnNotHeard, &[93][..]), (Plays::Film, &[18, 93, 200][..]), (Plays::FilmOverThem, &[93][..])] {
        for &late in all {
            let events = beside(what, late).await;
            let of = |said: bool| events.iter().filter_map(move |event| match event {
                Event::Said(words, _) | Event::Final(words) if said => Some(words.text.clone()),
                Event::Text(words) if !said => Some(words.text()),
                Event::SoFar(words) if !said => Some(words.clone()),
                _ => None,
            });
            let words: Vec<String> = of(true).filter(|text| !text.is_empty()).collect();
            // What they said while the film began is lost, not half heard.
            assert_eq!(words, ["5"], "{what:?} after {late} ms: {events:?}");
            let is_own = matches!(what, Plays::Own | Plays::OwnHeard | Plays::OwnNotHeard);
            // Its own voice is known before it sounds, a film a moment later.
            assert!(!is_own || !of(false).any(|text| text.contains('3')), "{what:?} after {late} ms: {events:?}");
            let why = if is_own { talk::own_voice::Covered::OwnVoice } else { talk::own_voice::Covered::Loudspeaker };
            // A yes counts only where it is known that nothing was played.
            let beside = events.iter().find_map(|event| match event {
                Event::Said(words, _) | Event::Final(words) if words.text == "5" => Some(words.beside),
                _ => None,
            });
            let known = match what {
                Plays::OwnHeard => Beside::Silent,
                _ => Beside::Unknown,
            };
            assert_eq!(beside, Some(known), "{what:?} after {late} ms");
            let told = events.iter().filter(|event| matches!(event, Event::Notice(Some(n)) if n.kind == NoticeKind::LoudspeakerUnknown)).count();
            assert_eq!(told, usize::from(what == Plays::OwnNotHeard), "{what:?}");
            let deaf: Vec<_> = events.iter().filter_map(|event| if let Event::Deaf(deaf) = event { Some(*deaf) } else { None }).collect();
            let hidden = [Some(Deafened { why, cut: what == Plays::FilmOverThem }), None];
            // A short word of its own is not worth telling.
            assert_eq!(deaf, if is_own { &hidden[..0] } else { &hidden[..] }, "{what:?} after {late} ms");
            assert!(!events.iter().any(|event| matches!(event, Event::CutsIn(_))), "{what:?} after {late} ms: {events:?}");
        }
    }
}
