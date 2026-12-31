//! What the microphone must not take for the person: Meccha's own voice and
//! whatever else this computer plays. While something sounds, and a moment
//! after, nothing that is heard counts.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::play::AHEAD;

/// So long after its end a sound may still be heard: the walls, a wireless
/// loudspeaker, the way through the system.
pub const ECHO: Duration = Duration::from_millis(500);
/// What is played this soon after its own voice is the end of that voice.
const SAME: Duration = Duration::from_secs(1);

/// Meccha's own voice, as the loudspeaker is given it: since when, and until
/// when it may be heard.
#[derive(Debug, Default)]
pub struct OwnVoice(Mutex<Option<(Instant, Instant)>>);

impl OwnVoice {
    /// A piece of it goes to the loudspeaker now.
    pub fn sounds(&self) {
        let now = Instant::now();
        let from = self.last().filter(|(_, until)| now < *until).map_or(now, |(from, _)| from);
        self.set(from, now + Duration::from_millis(u64::from(AHEAD)) + ECHO);
    }

    /// It was silenced: what waited in the system is gone.
    pub fn is_silenced(&self) {
        let soon = Instant::now() + ECHO;
        if let Some((from, _)) = self.last().filter(|(_, until)| *until > soon) {
            self.set(from, soon);
        }
    }

    fn set(&self, from: Instant, until: Instant) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some((from, until));
    }

    fn last(&self) -> Option<(Instant, Instant)> {
        *self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether the microphone may hear it now.
    pub fn is_heard(&self) -> bool {
        self.last().is_some_and(|(_, until)| Instant::now() < until)
    }

    /// Whether what this computer plays now may be this voice.
    pub(crate) fn is_near(&self) -> bool {
        self.last().is_some_and(|(_, until)| Instant::now() < until + SAME)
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
