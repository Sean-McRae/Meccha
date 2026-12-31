//! Speaking: sentences go in as they are written, and are heard one after
//! the other without a gap. One thread makes the sound of the next sentence
//! while another plays this one. [`Says::hush`] is silent within a
//! [`play::PIECE`], whatever either of them is doing.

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
    /// Samples given to the loudspeaker, in seconds.
    played: f64,
}

/// A second of speech has about so many letters: for a sentence whose sound
/// is not made to its end yet.
const LETTERS: f64 = 14.0;

fn play(shared: &Shared, opens: &Opens, told: &UnboundedSender<Told>, own: &OwnVoice) {
    let mut speaker: Option<(u32, Box<dyn Speaker>)> = None;
    let mut now: Option<Now> = None;
    let mut busy = false;
    // Since when there is nothing to say.
    let mut idle = Instant::now();
    loop {
        let mut state = shared.state();
        if let Some(cut) = now.take_if(|now| now.round != state.round) {
            // What waited in the system was not heard.
            if let Some((_, speaker)) = &mut speaker {
                speaker.silence();
            }
            own.is_silenced();
            let heard = (cut.played - f64::from(play::AHEAD) / 1000.0).max(0.0);
            let whole = (cut.letters as f64 / LETTERS).max(cut.played).max(0.1);
            let _ = told.send(Told::Cut { id: cut.id, heard: (heard / whole) as f32 });
        }
        if state.closed {
            return;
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
                now = Some(Now { id, round, letters: text.chars().count(), played: 0.0 });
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
                for part in sound.chunks((rate / 1000 * play::PIECE).max(1) as usize) {
                    if shared.state().round != round {
                        break;
                    }
                    if this.played == 0.0 {
                        let _ = told.send(Told::Begins(this.id));
                    }
                    // Before it can be heard, and after: to hand it on may take long.
                    own.sounds();
                    let played = open.play(part);
                    own.sounds();
                    if let Err(error) = played {
                        speaker = None;
                        fail(shared, &mut now, round, told, error);
                        break;
                    }
                    this.played += part.len() as f64 / f64::from(rate);
                    let _ = told.send(Told::Level(loud(part)));
                }
            }
            Piece::Ends(id) => {
                // Its last moment still sounds.
                let left = Duration::from_millis(u64::from(play::AHEAD));
                let until = Instant::now() + left;
                let mut state = shared.state();
                while state.round == round && state.sound.is_empty() && Instant::now() < until {
                    state = shared.wait(state, until.saturating_duration_since(Instant::now()));
                }
                if state.round == round && now.take().is_some() {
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
}
