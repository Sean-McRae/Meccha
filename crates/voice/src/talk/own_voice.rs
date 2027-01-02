//! What the microphone must not take for the person: Meccha's own voice and
//! whatever else this computer plays. While something else sounds, and a
//! moment after, nothing that is heard counts; its own voice is told apart
//! from the person ([`super::apart`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::features::RATE;
use crate::play::AHEAD;
use crate::sound::Resampler;

/// So long after its end a sound may still be heard: the walls, a wireless
/// loudspeaker, the way through the system.
pub const ECHO: Duration = Duration::from_millis(500);
/// What is played this soon after its own voice is the end of that voice.
const SAME: Duration = Duration::from_secs(1);

/// So much of what it said is kept, in samples.
const KEPT: i64 = 3 * RATE as i64;
/// After so much speaking without a mistake one is forgiven.
const FORGIVES: u32 = 60 * RATE as u32;
/// After such a gap in what the loudspeaker is given it begins anew.
const GAP: i64 = RATE as i64 / 20;

/// What it said, sample by sample at [`RATE`], in step with the clock.
#[derive(Default)]
struct Line {
    sound: VecDeque<f32>,
    /// The number of the sample after the last.
    end: i64,
    change: Option<(u32, Resampler)>,
    /// From which sample on it was quieter, and from which on no longer.
    soft: VecDeque<(i64, bool)>,
}

/// Meccha's own voice, as the loudspeaker is given it.
pub struct OwnVoice {
    /// Since when, and until when it may be heard.
    heard: Mutex<Option<(Instant, Instant)>>,
    line: Mutex<Line>,
    /// The first sample of the line.
    zero: Instant,
    /// So often it took something for the person, and nobody had spoken; and
    /// how much it has said since then.
    doubts: AtomicU32,
    since: AtomicU32,
    /// Somebody may be speaking: it is to be quieter.
    soft: AtomicBool,
    /// Until when the sound that says "ready" may be heard.
    rings: Mutex<Option<Instant>>,
}

impl Default for OwnVoice {
    fn default() -> OwnVoice {
        OwnVoice { heard: Mutex::default(), line: Mutex::default(), zero: Instant::now(), doubts: AtomicU32::new(0), since: AtomicU32::new(0), soft: AtomicBool::new(false), rings: Mutex::default() }
    }
}

impl std::fmt::Debug for OwnVoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("OwnVoice").field(&self.last()).finish()
    }
}

impl OwnVoice {
    /// This goes to the loudspeaker next.
    pub fn says(&self, rate: u32, sound: &[f32]) {
        self.says_at(self.at(Instant::now()), rate, sound);
    }

    pub(crate) fn says_at(&self, now: i64, rate: u32, sound: &[f32]) {
        let mut line = self.line();
        let Line { sound: kept, end, change, .. } = &mut *line;
        if now > *end + GAP {
            let gap = (now - *end).min(KEPT) as usize;
            kept.extend(std::iter::repeat_n(0.0, gap));
            (*end, *change) = (now, None);
        }
        if change.as_ref().is_none_or(|(of, _)| *of != rate) {
            *change = Some((rate, Resampler::new(rate)));
        }
        let Some((_, change)) = change else { return };
        let sound = change.push(sound);
        *end += sound.len() as i64;
        if self.since.fetch_add(sound.len() as u32, SeqCst) > FORGIVES {
            self.since.store(0, SeqCst);
            let doubts = self.doubts();
            let _ = self.doubts.compare_exchange(doubts, doubts.saturating_sub(1), SeqCst, SeqCst);
        }
        kept.extend(sound);
        let old = kept.len().saturating_sub(KEPT as usize);
        kept.drain(..old);
    }

    /// It is to be quieter from now on, or as loud as before.
    pub(crate) fn softer(&self, soft: bool) {
        self.soft.store(soft, SeqCst);
    }

    pub(crate) fn is_soft(&self) -> bool {
        self.soft.load(SeqCst)
    }

    /// What it says from here on is quieter, or no longer.
    pub(crate) fn turns(&self, soft: bool) {
        let line = &mut *self.line();
        if line.soft.back().is_some_and(|(_, was)| *was) != soft {
            line.soft.push_back((line.end, soft));
            let old = line.soft.len().saturating_sub(16);
            line.soft.drain(..old);
        }
    }

    /// Whether it was quieter at that sample.
    pub(crate) fn was_soft(&self, at: i64) -> bool {
        self.line().soft.iter().rev().find(|(from, _)| *from <= at).is_some_and(|(_, soft)| *soft)
    }

    /// The number of the sample that is due at this moment.
    pub(crate) fn at(&self, when: Instant) -> i64 {
        (when.saturating_duration_since(self.zero).as_secs_f64() * RATE as f64) as i64
    }

    /// What it said from one sample to another: silence where it was silent.
    pub(crate) fn said(&self, from: i64, to: i64) -> Vec<f32> {
        let line = self.line();
        let first = line.end - line.sound.len() as i64;
        (from..to).map(|n| usize::try_from(n - first).ok().and_then(|n| line.sound.get(n)).copied().unwrap_or(0.0)).collect()
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        self.line.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// It fell silent for somebody, and nobody had spoken.
    pub fn doubt(&self) {
        self.doubts.fetch_add(1, SeqCst);
        self.since.store(0, SeqCst);
    }

    /// It fell silent for somebody, and they spoke.
    pub fn trust(&self) {
        self.doubts.store(0, SeqCst);
    }

    pub(crate) fn doubts(&self) -> u32 {
        self.doubts.load(SeqCst)
    }

    /// A piece of it goes to the loudspeaker now.
    pub fn sounds(&self) {
        let now = Instant::now();
        let from = self.last().filter(|(_, until)| now < *until).map_or(now, |(from, _)| from);
        self.set(from, now + Duration::from_millis(u64::from(AHEAD)) + ECHO);
    }

    /// It was silenced: what waited in the system is gone.
    pub fn is_silenced(&self) {
        let now = self.at(Instant::now());
        {
            let line = &mut *self.line();
            let gone = (line.end - now).clamp(0, line.sound.len() as i64);
            line.sound.truncate(line.sound.len() - gone as usize);
            line.end -= gone;
            // What comes next follows none of it.
            line.change = None;
        }
        let soon = Instant::now() + ECHO;
        if let Some((from, _)) = self.last().filter(|(_, until)| *until > soon) {
            self.set(from, soon);
        }
    }

    fn set(&self, from: Instant, until: Instant) {
        *self.heard.lock().unwrap_or_else(|p| p.into_inner()) = Some((from, until));
    }

    fn last(&self) -> Option<(Instant, Instant)> {
        *self.heard.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A sound of its own that is no voice goes to the loudspeaker now, for so
    /// long. It hides nobody: who speaks is heard beside it.
    pub fn rings_for(&self, time: Duration) {
        *self.rings.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now() + time + Duration::from_millis(u64::from(AHEAD)) + ECHO * 2);
    }

    /// Whether what this computer plays now may be that sound.
    pub(crate) fn rings(&self) -> bool {
        self.rings.lock().unwrap_or_else(|p| p.into_inner()).is_some_and(|until| Instant::now() < until)
    }

    /// Whether the microphone may hear it now.
    pub fn is_heard(&self) -> bool {
        self.last().is_some_and(|(_, until)| Instant::now() < until)
    }

    /// Whether what this computer plays now may be this voice.
    pub(crate) fn is_near(&self) -> bool {
        self.last().is_some_and(|(_, until)| Instant::now() < until + SAME)
    }

    /// Whether it could be heard until so long ago, or can be still.
    pub(crate) fn is_near_by(&self, ago: Duration) -> bool {
        self.last().is_some_and(|(_, until)| Instant::now() < until + ago - ECHO)
    }

    /// When it began to speak the last time.
    pub(crate) fn began(&self) -> Option<Instant> {
        self.last().map(|(from, _)| from)
    }
}

/// Why nothing that is heard counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Covered {
    OwnVoice,
    /// This computer plays something else.
    Loudspeaker,
}

/// From when on, and until when, the microphone counts for nothing.
#[derive(Default)]
pub(crate) struct Deaf {
    why: Option<Covered>,
    /// They were in the middle of something: what follows is no beginning.
    cut: bool,
    /// Frames without speech until now.
    rests: usize,
    over: Option<Instant>,
}

impl Deaf {
    /// Half a second without a word: whoever speaks now begins.
    const RESTS: usize = 16;
    /// And a second, where they were cut off.
    const CUT: usize = 32;
    /// Somebody else in the room speaks on and on: not for ever.
    const MOST: Duration = Duration::from_secs(5);

    pub fn why(&self) -> Option<Covered> {
        self.why
    }

    /// Something sounds. `cut`: the person was speaking.
    pub fn begins(&mut self, why: Covered, cut: bool) {
        (self.why, self.over) = (Some(why), None);
        self.cut |= cut;
    }

    /// Nothing sounds; one more frame was heard, with speech or without.
    /// Whether it counts for nothing all the same.
    pub fn takes(&mut self, sounds: bool, speech: bool) -> bool {
        self.rests = if speech { 0 } else { self.rests + 1 };
        if self.why.is_some() && !sounds {
            let over = *self.over.get_or_insert_with(Instant::now);
            if self.rests > if self.cut { Deaf::CUT } else { Deaf::RESTS } || over.elapsed() > Deaf::MOST {
                *self = Deaf::default();
            }
        }
        self.why.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_heard_for_a_moment_after_its_end() {
        let own = OwnVoice::default();
        assert!(!own.is_heard() && !own.is_near());
        own.sounds();
        own.is_silenced();
        assert!(own.is_heard());
        std::thread::sleep(ECHO + Duration::from_millis(20));
        assert!(!own.is_heard() && own.is_near());
    }

    #[test]
    fn it_knows_where_it_was_quieter() {
        let own = OwnVoice::default();
        for (n, soft) in [false, true, true, false].into_iter().enumerate() {
            own.turns(soft);
            own.says_at(160 * n as i64, RATE as u32, &[0.1; 160]);
        }
        let from = own.line().end - 4 * 160;
        let was: Vec<bool> = (0..4).map(|n| own.was_soft(from + 160 * n + 80)).collect();
        assert_eq!(was, [false, true, true, false]);
    }

    #[test]
    fn it_listens_again_from_a_beginning_on() {
        for (cut, rests) in [(false, Deaf::RESTS), (true, Deaf::CUT)] {
            let mut deaf = Deaf::default();
            assert!(!deaf.takes(false, true));
            deaf.begins(Covered::OwnVoice, cut);
            assert!(deaf.takes(true, true));
            // It is over, in the middle of a word of theirs.
            assert!((0..5).all(|_| deaf.takes(false, true)));
            assert!((0..rests).all(|_| deaf.takes(false, false)));
            assert!(!deaf.takes(false, false) && !deaf.takes(false, true) && deaf.why().is_none());
        }
    }
}
