//! Speaking: sentences go in as they are written, and are heard one after
//! the other without a gap. One thread makes the sound of the next sentence
//! while another plays this one. [`Says::hush`] is silent within a
//! [`play::PIECE`], whatever either of them is doing, and so is
//! [`Says::hold`], after which it can go on.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use super::super::play::{self, Speaker};
use super::super::VoiceError;
use super::mouth::Mouth;
use super::own_voice::OwnVoice;

/// Sound made ahead of what is heard, in seconds. More would be thrown away
/// when the person cuts in.
const READY: f64 = 12.0;
/// With nothing to say for so long the loudspeaker is let go.
const IDLE: Duration = Duration::from_secs(3);

/// What becomes of a sentence. The number is the one it was given with.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    /// It begins to sound.
    Begins(u64),
    /// It was heard to its end.
    Ends(u64),
    /// It was cut off, `heard` (0 to 1) of it had sounded.
    Cut { id: u64, heard: f32 },
    /// It is held in the middle; it begins again where it goes on.
    Halts { id: u64, heard: f32 },
    /// It cannot be said; the ones after it are tried all the same.
    Failed(u64, VoiceError),
    /// How loud it is now, 0 to 1, 50 times a second.
    Level(f32),
    /// Everything it was given has been heard.
    Silent,
}

pub type Opens = Box<dyn Fn(u32) -> Result<Box<dyn Speaker>, VoiceError> + Send>;

enum Piece {
    Begins(u64, String),
    Sound(u32, Vec<f32>),
    Ends(u64),
    Failed(u64, VoiceError),
}

#[derive(Default)]
struct State {
    /// Counts the silences: what was begun before the last one is over.
    round: u64,
    texts: VecDeque<(u64, String, String)>,
    /// One is being made into sound.
    making: bool,
    sound: VecDeque<Piece>,
    /// Seconds of it.
    ready: f64,
    /// Silent, and what there is to say waits.
    held: bool,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>, most: Duration) -> MutexGuard<'a, State> {
        self.changed.wait_timeout(state, most).unwrap_or_else(|p| p.into_inner()).0
    }
}

/// The voice while the mode is on; dropping it is silence for good.
pub struct Says(Arc<Shared>);

impl Says {
    pub fn new(mouth: Box<dyn Mouth>, opens: Opens, told: UnboundedSender<Told>, own: Arc<OwnVoice>) -> Says {
        let shared = Arc::new(Shared::default());
        let (makes, plays) = (shared.clone(), shared.clone());
        super::super::spawn("voice-makes", move || make(&makes, mouth));
        super::super::spawn("voice-plays", move || play(&plays, &opens, &told, &own));
        Says(shared)
    }

    /// Says `text` after what it has to say already.
    pub fn say(&self, id: u64, text: &str, language: &str) {
        self.0.state().texts.push_back((id, text.to_string(), language.to_string()));
        self.0.changed.notify_all();
    }

    /// Silent at once, in the middle of a word; all of it waits.
    pub fn hold(&self) {
        self.0.state().held = true;
        self.0.changed.notify_all();
    }

    /// On from there, or a little before: from where a word began.
    pub fn go_on(&self) {
        self.0.state().held = false;
        self.0.changed.notify_all();
    }

    /// Silent at once; nothing of what waits is said any more.
    pub fn hush(&self) {
        let mut state = self.0.state();
        state.round += 1;
        state.texts.clear();
        state.sound.clear();
        state.ready = 0.0;
        drop(state);
        self.0.changed.notify_all();
    }
}

impl Drop for Says {
    fn drop(&mut self) {
        self.hush();
        self.0.state().closed = true;
        self.0.changed.notify_all();
    }
}

fn make(shared: &Shared, mut mouth: Box<dyn Mouth>) {
    mouth.warm_up();
    let mut state = shared.state();
    loop {
        if state.closed {
            return;
        }
        let Some((id, text, language)) = (state.ready < READY).then(|| state.texts.pop_front()).flatten() else {
            state = shared.wait(state, Duration::from_millis(500));
            continue;
        };
        let round = state.round;
        state.making = true;
        state.sound.push_back(Piece::Begins(id, text.clone()));
        drop(state);
        let mut emit = |rate: u32, sound: &[f32]| {
            let mut state = shared.state();
            if state.round != round || state.closed {
                return false;
            }
            state.ready += sound.len() as f64 / f64::from(rate.max(1));
            state.sound.push_back(Piece::Sound(rate, sound.to_vec()));
            shared.changed.notify_all();
            true
        };
        let said = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| mouth.say(&text, &language, &mut emit)))
            .unwrap_or_else(|_| Err(VoiceError::new(super::super::ErrorKind::Internal, "The voice stopped unexpectedly", "Start voice mode again")));
        state = shared.state();
        state.making = false;
        if state.round == round {
            state.sound.push_back(match said {
                Ok(()) => Piece::Ends(id),
                Err(error) => Piece::Failed(id, error),
            });
        }
        shared.changed.notify_all();
    }
}

/// The sentence that sounds now.
struct Now {
    id: u64,
    round: u64,
    letters: usize,
    /// What the loudspeaker was given of it, and at which rate.
    given: Vec<f32>,
    rate: u32,
    /// It was told that it sounds, and that it is held.
    begun: bool,
    held: bool,
}

impl Now {
    /// How much of it was heard, 0 to 1: what waits in the system was not.
    fn heard(&self) -> f32 {
        let given = self.given.len() as f64 / f64::from(self.rate.max(1));
        let whole = (self.letters as f64 / LETTERS).max(given).max(0.1);
        ((given - f64::from(play::AHEAD) / 1000.0).max(0.0) / whole) as f32
    }

    /// Takes back what was not heard, and the word before it: from the
    /// quietest moment of the last while on.
    fn takes_back(&mut self) -> Vec<f32> {
        let piece = (self.rate / 1000 * play::PIECE).max(1) as usize;
        let heard = self.given.len().saturating_sub((self.rate / 1000 * play::AHEAD) as usize) / piece;
        let first = heard.saturating_sub((WORD / play::PIECE) as usize);
        let loud = |n: &usize| self.given[n * piece..(n + 1) * piece].iter().map(|s| s * s).sum::<f32>();
        let from = (first..heard).min_by(|a, b| loud(a).total_cmp(&loud(b))).unwrap_or(0);
        self.given.split_off(from * piece)
    }
}

/// A second of speech has about so many letters: for a sentence whose sound
/// is not made to its end yet.
const LETTERS: f64 = 14.0;
/// So far back, in milliseconds, a word has begun.
const WORD: u32 = 600;
/// So loud is it while somebody may be speaking: 12 dB less.
pub(super) const SOFT: f32 = 0.25;

fn play(shared: &Shared, opens: &Opens, told: &UnboundedSender<Told>, own: &OwnVoice) {
    let mut speaker: Option<(u32, Box<dyn Speaker>)> = None;
    let mut now: Option<Now> = None;
    let mut busy = false;
    let mut loudness = 1.0;
    // Since when there is nothing to say.
    let mut idle = Instant::now();
    loop {
        let mut state = shared.state();
        // Held, it is silent already, and that was told.
        if let Some(cut) = now.take_if(|now| now.round != state.round).filter(|cut| !cut.held) {
            // What waited in the system was not heard.
            if let Some((_, speaker)) = &mut speaker {
                speaker.silence();
            }
            own.is_silenced();
            own.softer(false);
            let _ = told.send(Told::Cut { id: cut.id, heard: cut.heard() });
        }
        if state.closed {
            return;
        }
        if state.held {
            if let Some(this) = now.as_mut().filter(|now| !now.held) {
                if let Some((_, speaker)) = &mut speaker {
                    speaker.silence();
                }
                own.is_silenced();
                own.softer(false);
                let _ = told.send(Told::Halts { id: this.id, heard: this.heard() });
                let back = this.takes_back();
                state.ready += back.len() as f64 / f64::from(this.rate.max(1));
                state.sound.push_front(Piece::Sound(this.rate, back));
                (this.held, this.begun) = (true, false);
            }
            drop(shared.wait(state, Duration::from_secs(60)));
            continue;
        }
        if let Some(this) = &mut now {
            this.held = false;
        }
        let Some(piece) = state.sound.pop_front() else {
            if busy && now.is_none() && !state.making && state.texts.is_empty() {
                busy = false;
                idle = Instant::now();
                let _ = told.send(Told::Silent);
            }
            state = shared.wait(state, if speaker.is_some() { IDLE } else { Duration::from_secs(60) });
            if !busy && !state.making && state.texts.is_empty() && state.sound.is_empty() && idle.elapsed() >= IDLE {
                drop(state);
                speaker = None;
            }
            continue;
        };
        let round = state.round;
        if let Piece::Sound(rate, sound) = &piece {
            state.ready = (state.ready - sound.len() as f64 / f64::from((*rate).max(1))).max(0.0);
        }
        drop(state);
        shared.changed.notify_all();
        busy = true;
        match piece {
            Piece::Begins(id, text) => {
                now = Some(Now { id, round, letters: text.chars().count(), given: Vec::new(), rate: 0, begun: false, held: false });
            }
            Piece::Sound(rate, sound) => {
                let Some(this) = &mut now else { continue };
                if speaker.as_ref().is_none_or(|(open, _)| *open != rate) {
                    speaker = match opens(rate) {
                        Ok(open) => Some((rate, open)),
                        Err(error) => {
                            fail(shared, &mut now, round, told, error);
                            continue;
                        }
                    };
                }
                let Some((_, open)) = &mut speaker else { continue };
                this.rate = rate;
                let mut at = 0;
                for part in sound.chunks((rate / 1000 * play::PIECE).max(1) as usize) {
                    let mut state = shared.state();
                    if state.round != round {
                        break;
                    }
                    if state.held {
                        state.ready += (sound.len() - at) as f64 / f64::from(rate.max(1));
                        state.sound.push_front(Piece::Sound(rate, sound[at..].to_vec()));
                        break;
                    }
                    drop(state);
                    at += part.len();
                    if !std::mem::replace(&mut this.begun, true) {
                        let _ = told.send(Told::Begins(this.id));
                    }
                    let sound = turned(part, &mut loudness, own.is_soft());
                    // Before it can be heard, and after: to hand it on may take long.
                    own.sounds();
                    own.turns(loudness < 1.0);
                    own.says(rate, &sound);
                    let played = open.play(&sound);
                    own.sounds();
                    if let Err(error) = played {
                        speaker = None;
                        fail(shared, &mut now, round, told, error);
                        break;
                    }
                    this.given.extend_from_slice(part);
                    let _ = told.send(Told::Level(loud(part)));
                }
            }
            Piece::Ends(id) => {
                // Its last moment still sounds.
                let left = Duration::from_millis(u64::from(play::AHEAD));
                let until = Instant::now() + left;
                let mut state = shared.state();
                while state.round == round && !state.held && state.sound.is_empty() && Instant::now() < until {
                    state = shared.wait(state, until.saturating_duration_since(Instant::now()));
                }
                if state.round == round && state.held {
                    state.sound.push_front(Piece::Ends(id));
                } else if state.round == round && now.take().is_some() {
                    let _ = told.send(Told::Ends(id));
                }
            }
            Piece::Failed(id, error) => {
                now = None;
                let _ = told.send(Told::Failed(id, error));
            }
        }
    }
}

/// The sentence cannot be heard: the rest of its sound is not tried.
fn fail(shared: &Shared, now: &mut Option<Now>, round: u64, told: &UnboundedSender<Told>, error: VoiceError) {
    let Some(this) = now.take() else { return };
    let mut state = shared.state();
    if state.round == round {
        while matches!(state.sound.front(), Some(Piece::Sound(..))) {
            state.sound.pop_front();
        }
    }
    drop(state);
    let _ = told.send(Told::Failed(this.id, error));
}

/// A piece of its voice, quieter or not; from one to the other without a jump.
pub(super) fn turned(part: &[f32], loudness: &mut f32, soft: bool) -> Vec<f32> {
    let from = std::mem::replace(loudness, if soft { SOFT } else { 1.0 });
    let step = (*loudness - from) / part.len().max(1) as f32;
    part.iter().enumerate().map(|(n, s)| s * (from + step * (n + 1) as f32)).collect()
}

/// For the eye: loudness on the scale the microphone's levels use.
fn loud(sound: &[f32]) -> f32 {
    super::super::sound::level(sound, true).height
}

#[cfg(test)]
mod tests {
    use super::super::mouth::Emit;
    use super::*;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    /// Says every letter in 10 ms.
    struct Quick;

    impl Mouth for Quick {
        fn say(&mut self, text: &str, _: &str, emit: Emit) -> Result<(), VoiceError> {
            if text == "broken" {
                return Err(VoiceError::new(super::super::super::ErrorKind::Internal, "no", "none"));
            }
            for _ in text.chars() {
                if !emit(16_000, &[0.1; 160]) {
                    break;
                }
            }
            Ok(())
        }
    }

    fn says() -> (Says, UnboundedReceiver<Told>) {
        let (tell, told) = unbounded_channel();
        (Says::new(Box::new(Quick), Box::new(|rate| Ok(Box::new(play::Nowhere::new(rate)))), tell, Arc::default()), told)
    }

    async fn next(told: &mut UnboundedReceiver<Told>) -> Told {
        loop {
            match tokio::time::timeout(Duration::from_secs(10), told.recv()).await.expect("nothing was told").expect("it ended") {
                Told::Level(_) => {}
                other => return other,
            }
        }
    }

    #[tokio::test]
    async fn sentences_are_heard_one_after_the_other() {
        let (says, mut told) = says();
        says.say(1, &"a".repeat(30), "en");
        says.say(2, "broken", "en");
        says.say(3, &"b".repeat(30), "en");
        for expected in [Told::Begins(1), Told::Ends(1)] {
            assert_eq!(next(&mut told).await, expected);
        }
        assert!(matches!(next(&mut told).await, Told::Failed(2, _)));
        for expected in [Told::Begins(3), Told::Ends(3), Told::Silent] {
            assert_eq!(next(&mut told).await, expected);
        }
    }

    #[tokio::test]
    async fn it_falls_silent_at_once_and_says_how_far_it_was_heard() {
        let (says, mut told) = says();
        says.say(1, &"a".repeat(200), "en");
        says.say(2, "never heard", "en");
        assert_eq!(next(&mut told).await, Told::Begins(1));
        tokio::time::sleep(Duration::from_millis(700)).await;
        let asked = Instant::now();
        says.hush();
        let Told::Cut { id: 1, heard } = next(&mut told).await else { panic!("not cut off") };
        let took = asked.elapsed();
        println!("silent after {took:?}, {heard:.2} of it heard");
        assert!(took < Duration::from_millis(200), "{took:?}");
        // 0.7 of at least 14 seconds by its letters.
        assert!(heard > 0.01 && heard < 0.2, "{heard}");
        assert_eq!(next(&mut told).await, Told::Silent);
        // And it speaks again.
        says.say(3, "on", "en");
        assert_eq!(next(&mut told).await, Told::Begins(3));
    }

    #[test]
    fn it_becomes_quieter_without_a_jump() {
        let (mut loudness, whole) = (1.0, [0.8; 320]);
        let sound: Vec<f32> = [false, true, true, false].into_iter().flat_map(|soft| turned(&whole, &mut loudness, soft)).collect();
        assert!(sound.windows(2).all(|two| (two[1] - two[0]).abs() < 0.01));
        assert_eq!((sound[0], loudness), (0.8, 1.0));
        assert!((sound[700] - 0.8 * SOFT).abs() < 1e-3, "{}", sound[700]);
    }

    #[tokio::test]
    async fn held_in_the_middle_it_goes_on_from_there() {
        let (says, mut told) = says();
        says.say(1, &"a".repeat(200), "en");
        says.say(2, "bb", "en");
        assert_eq!(next(&mut told).await, Told::Begins(1));
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let asked = Instant::now();
        says.hold();
        assert!(matches!(next(&mut told).await, Told::Halts { id: 1, .. }));
        assert!(asked.elapsed() < Duration::from_millis(200), "{:?}", asked.elapsed());
        assert!(tokio::time::timeout(Duration::from_millis(400), next(&mut told)).await.is_err(), "it spoke while it was held");
        says.go_on();
        let on = Instant::now();
        for expected in [Told::Begins(1), Told::Ends(1), Told::Begins(2), Told::Ends(2), Told::Silent] {
            assert_eq!(next(&mut told).await, expected);
        }
        // Of two seconds most of one is left, and not all of both.
        assert!((600..1900).contains(&on.elapsed().as_millis()), "{:?}", on.elapsed());
        // Held and then silenced: nothing of it comes back.
        says.say(3, &"a".repeat(200), "en");
        assert_eq!(next(&mut told).await, Told::Begins(3));
        says.hold();
        assert!(matches!(next(&mut told).await, Told::Halts { id: 3, .. }));
        says.hush();
        says.say(4, "on", "en");
        says.go_on();
        assert_eq!(next(&mut told).await, Told::Begins(4));
    }
}
