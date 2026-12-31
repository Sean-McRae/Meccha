//! Whole sessions with a made-up microphone and a made-up model.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::capture::{Heard, Source};
use super::engine::{Detector, Engine, Parts};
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
