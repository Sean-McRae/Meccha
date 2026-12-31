//! Whether this computer plays something while the microphone is open: its
//! own voice, a film, a call. While it does, nothing the microphone hears
//! counts ([`crate::talk::own_voice`]). Nothing of it is kept, and it leaves
//! the machine as little as the microphone's sound does.
//!
//! [`Clear`] is to take what is played out of what the microphone hears, so
//! that one can speak while it plays. It is switched off ([`CANCELS`]): with
//! it Meccha still heard itself.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sonora::config::{EchoCanceller, NoiseSuppression, NoiseSuppressionLevel};
use sonora::{AudioProcessing, Config, StreamConfig};

use crate::features::RATE;
use crate::talk::own_voice::ECHO;
use crate::Beside;

/// Opens what this computer plays, on the thread that then reads it: mono at
/// [`RATE`], in step with the clock, silence included.
pub type Played = fn() -> Result<Box<dyn FnMut() -> Result<Vec<f32>, String>>, String>;

/// Whether what is played is taken out. Not before that is proven with a real
/// loudspeaker in a real room: with a made-up one Meccha answered itself.
pub const CANCELS: bool = false;

/// Nothing was told of what is played for so long: it may be anything.
const UNTOLD: Duration = Duration::from_millis(500);

/// A hundredth of a second, the canceller's step.
const PART: usize = RATE / 100;
/// Each moment of the microphone is held against what was played so much
/// after it: an echo is found after its cause, never before.
const SAFE: i64 = PART as i64 * 2;
/// So long the microphone's sound waits for what was played with it, and at
/// most, where that comes late on this machine. Silence is told late, sound
/// at once, so what has not come by then was silence.
const WAITS: (usize, usize) = (PART * 3, PART * 12);
/// So far apart the two have lost each other (the machine stood still, or
/// there is another microphone).
const LATE: i64 = PART as i64 * 25;
/// Nothing was told of what is played for so long: it is not known.
const STALLED: i64 = PART as i64 * 40;

/// Quieter than this is nothing that could be heard as a word.
const SILENT: f32 = 0.0003;
/// Its echo goes round the room for so many parts more, or comes late from a
/// wireless loudspeaker.
const ROOM: usize = 35;

/// What was played: samples in step with the clock, counted from when it was
/// first listened to.
#[derive(Default)]
struct Line {
    sound: VecDeque<f32>,
    /// The number of the first one that is kept.
    first: i64,
}

impl Line {
    fn end(&self) -> i64 {
        self.first + self.sound.len() as i64
    }

    fn at(&self, n: i64) -> f32 {
        usize::try_from(n - self.first).ok().and_then(|n| self.sound.get(n)).copied().unwrap_or(0.0)
    }

    /// Drops all before this one.
    fn forget(&mut self, before: i64) {
        let gone = (before - self.first).clamp(0, self.sound.len() as i64);
        self.sound.drain(..gone as usize);
        self.first += gone;
    }
}

/// Both sounds side by side, and what is left of the microphone's.
struct Clear {
    canceller: AudioProcessing,
    mic: Vec<f32>,
    /// What was played with the first sample of `mic`; none while it is not
    /// known what is played.
    next: Option<i64>,
    /// How far `next` was from where the clock wants it, at most, in the last
    /// so many samples. Sound comes late or in time, never early.
    off: (usize, i64),
    /// How far what is played was known last.
    told: i64,
    waits: usize,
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
        Clear { canceller: AudioProcessing::builder().config(config).capture_config(mono).render_config(mono).build(), mic: Vec::new(), next: None, off: (0, i64::MIN), told: 0, waits: WAITS.0, silent: ROOM, sounds: false }
    }

    /// What came from the microphone now, and what was played. `now`: the
    /// number of the sample that is played now, none where that is not known.
    fn take(&mut self, new: &[f32], played: &mut Line, now: Option<i64>) -> Vec<f32> {
        self.mic.extend_from_slice(new);
        match now {
            None => self.next = None,
            Some(now) if !new.is_empty() => self.keeps_step(now, new.len(), played.end()),
            Some(_) => {}
        }
        let end = played.end();
        if let Some(next) = self.next {
            // Taken for silence, and it was none: from now on it is waited for.
            if (self.told..end.min(next)).any(|n| played.at(n).abs() > SILENT) {
                self.waits = (self.waits + PART).min(WAITS.1);
            }
        }
        self.told = end;
        let mut left = Vec::with_capacity(self.mic.len());
        let (mut heard, mut gone) = ([0.0f32; PART], [0.0f32; PART]);
        let mut at = 0;
        while self.mic.len() - at >= PART {
            let mut sounds = [0.0f32; PART];
            if let Some(next) = &mut self.next {
                let upto = *next + PART as i64;
                if upto > end && self.mic.len() - at <= self.waits {
                    break;
                }
                for (sound, n) in sounds.iter_mut().zip(*next..upto) {
                    *sound = played.at(n);
                }
                *next = upto;
            }
            let loud = sounds.iter().map(|s| s * s).sum::<f32>() / PART as f32 > SILENT * SILENT;
            let unknown = self.next.is_some_and(|next| next - end > STALLED);
            self.silent = if loud || unknown { 0 } else { self.silent + 1 };
            self.sounds = (at > 0 && self.sounds) || self.silent < ROOM;
            let mic = &self.mic[at..at + PART];
            let taken = self.canceller.process_render_f32(&[&sounds], &mut [&mut gone]).is_ok() && self.canceller.process_capture_f32(&[mic], &mut [&mut heard]).is_ok();
            left.extend_from_slice(if taken { &heard } else { mic });
            at += PART;
        }
        self.mic.drain(..at);
        if let Some(next) = self.next {
            played.forget(next);
        }
        left
    }

    /// Holds both sounds together by the clock: `new` samples came just now.
    fn keeps_step(&mut self, now: i64, new: usize, end: i64) {
        let wanted = now - self.mic.len() as i64 + SAFE;
        let Some(next) = &mut self.next else {
            (self.next, self.off, self.told) = (Some(wanted), (0, i64::MIN), end);
            return;
        };
        let off = *next - wanted;
        if off.abs() > LATE {
            // What was played meanwhile is not known for sure.
            (*next, self.off, self.told, self.silent) = (wanted, (0, i64::MIN), end, 0);
            return;
        }
        self.off = (self.off.0 + new, self.off.1.max(off));
        // No two clocks run alike.
        if self.off.0 >= 2 * RATE {
            if self.off.1.abs() > SAFE {
                *next -= self.off.1;
            }
            self.off = (0, i64::MIN);
        }
    }
}

#[derive(Default)]
struct Shared {
    played: Mutex<Line>,
    /// When the first sample of it was played.
    began: Mutex<Option<Instant>>,
    /// When something was told of it last, and when that could be heard.
    told: Mutex<Option<Instant>>,
    loud: Mutex<Option<Instant>>,
    /// Why nothing is known of what is played.
    unknown: Mutex<Option<String>>,
    /// What is played is known by now.
    known: AtomicBool,
    over: AtomicBool,
}

/// Whether any part of it could be heard.
fn is_loud(sound: &[f32]) -> bool {
    sound.chunks(PART).any(|part| part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32 > SILENT * SILENT)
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
                let mut began = Instant::now();
                while !to.over.load(Ordering::SeqCst) {
                    let sound = read()?;
                    let now = Instant::now();
                    *lock(&to.told) = Some(now);
                    if is_loud(&sound) {
                        *lock(&to.loud) = Some(now);
                    }
                    if !CANCELS {
                        to.known.store(true, Ordering::SeqCst);
                        continue;
                    }
                    let mut played = lock(&to.played);
                    played.sound.extend(sound);
                    let end = played.end();
                    // Nothing is told before it is played: then it began sooner.
                    if let Some(at) = Instant::now().checked_sub(Duration::from_secs_f64(end as f64 / RATE as f64)) {
                        began = began.min(at);
                    }
                    *lock(&to.began) = Some(began);
                    // Nobody takes it before the microphone is open.
                    played.forget(end - RATE as i64);
                    to.known.store(true, Ordering::SeqCst);
                }
                Ok(())
            };
            if let Err(why) = read() {
                to.known.store(false, Ordering::SeqCst);
                *lock(&to.unknown) = Some(why);
                *lock(&to.began) = None;
            }
        });
        Echo { shared, clear: Clear::new() }
    }

    /// The microphone's sound, without what was played where that is taken
    /// out.
    pub fn take(&mut self, sound: Vec<f32>) -> Vec<f32> {
        if !CANCELS {
            return sound;
        }
        let mut played = lock(&self.shared.played);
        let now = lock(&self.shared.began).map(|began| (began.elapsed().as_secs_f64() * RATE as f64) as i64);
        self.clear.take(&sound, &mut played, now)
    }

    /// Whether something is played, or was until a moment ago: it may still
    /// be in the room.
    pub fn beside(&self) -> Beside {
        let since = |of: &Mutex<Option<Instant>>, most: Duration| lock(of).is_some_and(|at| at.elapsed() < most);
        match self.shared.known.load(Ordering::SeqCst) {
            false => Beside::Unknown,
            true if since(&self.shared.told, UNTOLD) && !since(&self.shared.loud, ECHO) => Beside::Silent,
            true => Beside::Sounds,
        }
    }

    /// Whether anything was heard of what is played since then. A system may
    /// give silence instead of saying that it does not let Meccha hear.
    pub fn heard_since(&self, then: Instant) -> bool {
        lock(&self.shared.loud).is_some_and(|loud| loud >= then)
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

    /// Both arrive in pieces, the loudspeaker's unevenly, and its silence a
    /// tenth of a second late, as `meccha_ears` tells it.
    fn goes_through(mic: &[f32], played: &[f32]) -> Vec<f32> {
        let (mut clear, mut line, mut out, mut given) = (Clear::new(), Line::default(), Vec::new(), 0);
        for (n, piece) in mic.chunks(330).enumerate() {
            let now = (n + 1) * 330;
            let mut upto = (now - (n % 3) * 100).min(played.len());
            if played[upto.saturating_sub(PART * 15)..upto].iter().all(|s| *s == 0.0) {
                upto = upto.saturating_sub(PART * 10);
            }
            line.sound.extend(&played[given..upto.max(given)]);
            given = given.max(upto);
            out.extend(clear.take(piece, &mut line, Some(now as i64)));
        }
        out
    }

    /// The loudspeaker begins after a second, and is silent from second 10 to
    /// 13. The person speaks from 11 to 13, and from 14 to 16 over it.
    #[test]
    #[ignore = "the canceller is switched off (CANCELS): with 18 ms from the loudspeaker to the microphone it took 8 dB away and 20 are wanted"]
    fn what_is_played_is_taken_out_and_the_person_stays() {
        let seconds = |from: usize, to: usize| from * RATE..to * RATE;
        let only = |sound: Vec<f32>, when: &dyn Fn(usize) -> bool| sound.into_iter().enumerate().map(|(n, s)| if when(n) { s } else { 0.0 }).collect::<Vec<f32>>();
        let played = only(speech(16, 7), &|n| n > RATE && !seconds(10, 13).contains(&n));
        let person = only(speech(16, 99), &|n| seconds(11, 13).contains(&n) || n >= 14 * RATE);
        let mut seen = Vec::new();
        for late in [160, 320, 640, 1500, 3200, 3700] {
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
    #[ignore = "the canceller is switched off (CANCELS)"]
    fn the_canceller_knows_what_can_be_heard() {
        let (mut clear, mut line, mut now) = (Clear::new(), Line::default(), 0);
        let mut plays = |sound: f32| {
            line.sound.extend([sound; PART]);
            now += PART as i64;
            clear.take(&[0.0; PART], &mut line, Some(now));
            clear.sounds
        };
        assert!((0..50).all(|_| !plays(0.0)));
        // It is known at once, and for as long as the room has it.
        let heard: Vec<bool> = (0..100).map(|n| plays(if n < 10 { 0.2 } else { 0.0 })).collect();
        assert_eq!(heard.iter().position(|h| *h), Some(0));
        assert_eq!(heard.iter().filter(|h| **h).count(), 10 + ROOM - 1);
        assert!(!heard[99]);
        // Nobody tells any more what is played: that is not silence.
        let stands = PART * 60;
        assert!(!clear.take(&vec![0.0; stands], &mut line, Some(now + stands as i64)).is_empty() && clear.sounds);
    }

    /// The microphone's clock is slower or faster than that of the machine,
    /// far more than a real one: they stay together, by more than nothing.
    #[test]
    #[ignore = "the canceller is switched off (CANCELS)"]
    fn two_clocks_stay_together() {
        for faster in [-1, 1] {
            let (mut clear, mut line, mut now, mut worst) = (Clear::new(), Line::default(), 0, (i64::MAX, i64::MIN));
            for n in 0..20_000 {
                let tick = if n % 10 == 0 { 330 - faster } else { 330 };
                now += tick;
                line.sound.extend((0..tick).map(|_| 0.1));
                clear.take(&[0.0; 330], &mut line, Some(now));
                let early = clear.next.unwrap() - (now - clear.mic.len() as i64);
                worst = (worst.0.min(early), worst.1.max(early));
            }
            assert!(worst.0 >= -SAFE && worst.1 <= 3 * SAFE, "{faster}: {worst:?}");
        }
    }

    #[test]
    #[ignore = "the canceller is switched off (CANCELS)"]
    fn nothing_is_lost_where_nothing_plays() {
        let person = speech(4, 5);
        let left = goes_through(&person, &[]);
        assert!(person.len() - left.len() <= WAITS.0 + PART);
        assert!((power(&person[RATE..]) - power(&left[RATE..])).abs() < 3.0);
    }

    /// A film of half a second, silence, and then nothing is told any more.
    #[test]
    fn what_is_played_is_known_while_it_can_be_heard() {
        let echo = Echo::new(|| {
            let mut piece = 0;
            Ok(Box::new(move || {
                piece += 1;
                std::thread::sleep(Duration::from_millis(if piece > 250 { 5_000 } else { 10 }));
                Ok(vec![if (50..100).contains(&piece) { 0.1 } else { 0.0001 }; PART])
            }))
        });
        let mut seen = vec![echo.beside()];
        let until = Instant::now() + Duration::from_secs(20);
        while seen.len() < 5 && Instant::now() < until {
            let now = echo.beside();
            if seen.last() != Some(&now) {
                seen.push(now);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(seen, [Beside::Unknown, Beside::Silent, Beside::Sounds, Beside::Silent, Beside::Sounds]);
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
