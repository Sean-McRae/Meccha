//! Takes out of what the microphone hears what this computer plays: its own
//! voice, a film, a call. What is played is known exactly (`Played`), the
//! room between the loudspeaker and the microphone is learned while it plays.
//! Nothing of it is kept, and it leaves the machine as little as the
//! microphone's sound does.
//!
//! What it cannot take out is somebody else in the room, and what other
//! devices play.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use sonora::config::{EchoCanceller, NoiseSuppression, NoiseSuppressionLevel};
use sonora::{AudioProcessing, Config, StreamConfig};

use crate::features::RATE;
use crate::Beside;

/// Opens what this computer plays, on the thread that then reads it: mono at
/// [`RATE`], in step with the clock, silence included.
pub type Played = fn() -> Result<Box<dyn FnMut() -> Result<Vec<f32>, String>>, String>;

/// A hundredth of a second, the canceller's step.
const PART: usize = RATE / 100;
/// What was played goes in so much earlier than the sound that reached the
/// machine with it: the canceller finds an echo after its cause, never before.
const LEAD: usize = PART * 8;
/// More than this waiting has lost its time (the machine stood still).
const LATE: usize = PART * 25;

/// Quieter than this is nothing that could be heard as a word.
const SILENT: f32 = 0.0003;
/// Its echo goes round the room for so many parts more, or comes late from a
/// wireless loudspeaker.
const ROOM: usize = 25;

/// Both sounds side by side, and what is left of the microphone's.
struct Clear {
    canceller: AudioProcessing,
    mic: Vec<f32>,
    began: bool,
    /// Parts since something was played.
    silent: usize,
    /// Something was played during what [`Clear::take`] gave last.
    sounds: bool,
}

impl Clear {
    fn new() -> Clear {
        let mono = StreamConfig::new(RATE as u32, 1);
        // What is left of a loud film is a murmur: taken out as noise, more of
        // the person's words are understood.
        let quieter = NoiseSuppression { level: NoiseSuppressionLevel::Moderate, ..Default::default() };
        let config = Config { echo_canceller: Some(EchoCanceller::default()), noise_suppression: Some(quieter), ..Default::default() };
        Clear { canceller: AudioProcessing::builder().config(config).capture_config(mono).render_config(mono).build(), mic: Vec::new(), began: false, silent: ROOM, sounds: false }
    }

    /// What came from the microphone now, and what was played up to now.
    fn take(&mut self, new: &[f32], played: &mut VecDeque<f32>) -> Vec<f32> {
        self.mic.extend_from_slice(new);
        let parts = self.mic.len() / PART;
        let needs = parts * PART;
        if parts == 0 {
            return Vec::new();
        }
        if !self.began || played.len() < needs || played.len() > needs + LATE {
            // What was played meanwhile is not known for sure.
            if std::mem::replace(&mut self.began, true) {
                self.silent = 0;
            }
            let level = needs + LEAD;
            while played.len() > level {
                played.pop_front();
            }
            while played.len() < level {
                played.push_front(0.0);
            }
        }
        let mut left = Vec::with_capacity(needs);
        self.sounds = false;
        let (mut heard, mut gone) = ([0.0f32; PART], [0.0f32; PART]);
        for mic in self.mic[..needs].chunks_exact(PART) {
            let sounds: Vec<f32> = played.drain(..PART).collect();
            let loud = sounds.iter().map(|s| s * s).sum::<f32>() / PART as f32 > SILENT * SILENT;
            self.silent = if loud { 0 } else { self.silent + 1 };
            self.sounds |= self.silent < ROOM;
            let taken = self.canceller.process_render_f32(&[&sounds], &mut [&mut gone]).is_ok() && self.canceller.process_capture_f32(&[mic], &mut [&mut heard]).is_ok();
            left.extend_from_slice(if taken { &heard } else { mic });
        }
        self.mic.drain(..needs);
        left
    }
}

#[derive(Default)]
struct Shared {
    played: Mutex<VecDeque<f32>>,
    /// Why nothing is known of what is played.
    unknown: Mutex<Option<String>>,
    /// What is played is known by now.
    known: AtomicBool,
    over: AtomicBool,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|p| p.into_inner())
}

/// The canceller of one session, with a thread that listens to what is
/// played for as long as it lasts.
pub struct Echo {
    shared: Arc<Shared>,
    clear: Clear,
}

impl Echo {
    pub fn new(open: Played) -> Echo {
        let shared = Arc::new(Shared::default());
        let to = shared.clone();
        crate::spawn("voice-played", move || {
            let read = || -> Result<(), String> {
                let mut read = open()?;
                while !to.over.load(Ordering::SeqCst) {
                    let sound = read()?;
                    to.known.store(true, Ordering::SeqCst);
                    let mut played = lock(&to.played);
                    played.extend(sound);
                    // Nobody takes it before the microphone is open.
                    let most = played.len().saturating_sub(RATE);
                    played.drain(..most);
                }
                Ok(())
            };
            if let Err(why) = read() {
                to.known.store(false, Ordering::SeqCst);
                *lock(&to.unknown) = Some(why);
                lock(&to.played).clear();
            }
        });
        Echo { shared, clear: Clear::new() }
    }

    /// The microphone's sound without what was played.
    pub fn take(&mut self, sound: &[f32]) -> Vec<f32> {
        self.clear.take(sound, &mut lock(&self.shared.played))
    }

    /// Whether something was played during what was taken last.
    pub fn beside(&self) -> Beside {
        match self.shared.known.load(Ordering::SeqCst) {
            false => Beside::Unknown,
            true if self.clear.sounds => Beside::Sounds,
            true => Beside::Silent,
        }
    }

    /// Told once: why what is played stays in.
    pub fn unknown(&self) -> Option<String> {
        lock(&self.shared.unknown).take()
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        self.shared.over.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Something like speech: noise in syllables, the same each time.
    fn speech(seconds: usize, seed: u64) -> Vec<f32> {
        let mut state = seed;
        let mut low = 0.0;
        (0..seconds * RATE)
            .map(|n| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let noise = (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0;
                low = 0.7 * low + 0.3 * noise;
                let syllable = (n as f32 / RATE as f32 * 4.0 * std::f32::consts::PI).sin().max(0.0);
                low * syllable * 0.4
            })
            .collect()
    }

    fn power(sound: &[f32]) -> f32 {
        10.0 * (sound.iter().map(|s| s * s).sum::<f32>() / sound.len() as f32).max(1e-12).log10()
    }

    /// The loudspeaker at the microphone, `late` samples after it was played.
    fn at_the_microphone(played: &[f32], late: usize) -> Vec<f32> {
        let of = |n: usize, by: usize| n.checked_sub(by).map_or(0.0, |n| played[n]);
        (0..played.len()).map(|n| 0.5 * of(n, late) + 0.2 * of(n, late + 90) - 0.1 * of(n, late + 400)).collect()
    }

    /// Both arrive in pieces, the loudspeaker's unevenly.
    fn goes_through(mic: &[f32], played: &[f32]) -> Vec<f32> {
        let (mut clear, mut waits, mut out, mut given) = (Clear::new(), VecDeque::new(), Vec::new(), 0);
        for (n, piece) in mic.chunks(330).enumerate() {
            let upto = ((n + 1) * 330 - (n % 3) * 100).min(played.len());
            waits.extend(&played[given..upto.max(given)]);
            given = given.max(upto);
            out.extend(clear.take(piece, &mut waits));
        }
        out
    }

    /// The loudspeaker is silent from second 10 to 13. The person speaks from
    /// 11 to 13, and from 14 to 16 over it.
    #[test]
    fn what_is_played_is_taken_out_and_the_person_stays() {
        let seconds = |from: usize, to: usize| from * RATE..to * RATE;
        let only = |sound: Vec<f32>, when: &dyn Fn(usize) -> bool| sound.into_iter().enumerate().map(|(n, s)| if when(n) { s } else { 0.0 }).collect::<Vec<f32>>();
        let played = only(speech(16, 7), &|n| !seconds(10, 13).contains(&n));
        let person = only(speech(16, 99), &|n| seconds(11, 13).contains(&n) || n >= 14 * RATE);
        let mut seen = Vec::new();
        for late in [300, 1500, 3200] {
            let echo = at_the_microphone(&played, late);
            let both: Vec<f32> = echo.iter().zip(&person).map(|(a, b)| a + b).collect();
            let (alone, left) = (goes_through(&echo, &played), goes_through(&both, &played));
            let over = seconds(14, 16).start..left.len();
            let less = power(&echo[seconds(6, 10)]) - power(&alone[seconds(6, 10)]);
            let lost = power(&person[seconds(11, 13)]) - power(&left[seconds(11, 13)]);
            let above = power(&left[over.clone()]) - power(&alone[over]);
            seen.push((late * 1000 / RATE, less, lost, above));
        }
        let table: String = seen.iter().map(|(late, less, lost, above)| format!("\n| {late} ms | {less:.0} dB | {lost:.0} dB | {above:.0} dB |")).collect();
        let table = format!("| the room is late by | the loudspeaker got quieter by | the person lost in its pauses | over it they are above what is left of it by |\n|---|---|---|---|{table}\n");
        // Into the log also when it passes.
        let _ = std::io::Write::write_all(&mut std::io::stderr(), table.as_bytes());
        for (_, less, lost, above) in seen {
            assert!(less > 20.0 && lost < 6.0 && above > 6.0, "\n{table}");
        }
    }

    #[test]
    fn what_is_played_is_known_while_it_can_be_heard() {
        let (mut clear, mut waits) = (Clear::new(), VecDeque::new());
        let mut plays = |sound: f32| {
            waits.extend([sound; PART]);
            clear.take(&[0.0; PART], &mut waits);
            clear.sounds
        };
        assert!((0..50).all(|_| !plays(0.0)));
        // It is known later by the lead, and for as long as the room has it.
        let heard: Vec<bool> = (0..100).map(|n| plays(if n < 10 { 0.2 } else { 0.0 })).collect();
        let first = heard.iter().position(|h| *h).unwrap();
        assert!(first <= LEAD / PART + 1, "{first}");
        assert_eq!(heard.iter().filter(|h| **h).count(), 10 + ROOM - 1);
        assert!(!heard[99]);
        // Nobody tells any more what is played: that is not silence.
        assert!(!clear.take(&[0.0; PART * 20], &mut waits).is_empty() && clear.sounds);
    }

    #[test]
    fn nothing_is_lost_where_nothing_plays() {
        let person = speech(4, 5);
        let left = goes_through(&person, &[]);
        assert!(person.len() - left.len() < PART);
        assert!((power(&person[RATE..]) - power(&left[RATE..])).abs() < 3.0);
    }

    #[test]
    fn why_it_is_not_known_is_told_once() {
        let echo = Echo::new(|| Err("no permission".into()));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < until {
            if let Some(why) = echo.unknown() {
                assert_eq!(why, "no permission");
                return assert_eq!(echo.unknown(), None);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("never told");
    }
}
