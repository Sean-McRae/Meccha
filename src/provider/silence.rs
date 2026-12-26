//! When a server that says nothing is gone.
//!
//! A server of one's own may think for many minutes without a word, and
//! nothing in that silence tells it from a line that died: it gets the long
//! patience (`RetryPolicy::stall`). Many servers do show that they are there
//! while they work, with a ping or an empty comment every so often. Once one
//! was seen to do that, its silence means something: it is measured by the
//! longest one it ever came back from. Nothing here goes by a server's name.

use super::ProviderError;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::time::Instant;

/// How often the longest silence it came back from it may be silent.
const TIMES: u32 = 4;

/// Where in a reply a silence falls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// Nothing of the reply is there yet.
    Before,
    /// It has begun, without a word of its content.
    Begun,
    /// Some of the content is there.
    Within,
}

/// What a server showed of its silences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Signs {
    /// A sign of life interrupted a silence that went on after it, by where
    /// it fell. A sign beside other events says nothing.
    pub before: bool,
    pub begun: bool,
    pub within: bool,
    /// The longest time without a byte that a reply went on after.
    pub longest_ms: u64,
}

impl Signs {
    /// How long this server may be silent there; `None` when it has not
    /// shown that it gives signs. `least` at any rate, and twice as long for
    /// every time this request was given up on for its silence: a wrong guess
    /// must not repeat itself.
    pub fn patience(&self, at: At, least: Duration, gone: u32) -> Option<Duration> {
        let shown = match at {
            // One that begins its reply and then thinks, with signs, does not
            // think before it begins.
            At::Before => self.before || self.begun,
            At::Begun | At::Within => self.begun || self.within,
        };
        let usual = Duration::from_millis(self.longest_ms).saturating_mul(TIMES);
        shown.then(|| least.max(usual).saturating_mul(1 << gone.min(16)))
    }

    pub fn any(&self) -> bool {
        self.before || self.begun || self.within
    }

    /// Both together.
    pub fn with(self, other: Signs) -> Signs {
        Signs { before: self.before || other.before, begun: self.begun || other.begun, within: self.within || other.within, longest_ms: self.longest_ms.max(other.longest_ms) }
    }
}

/// Listens to one reply.
pub struct Watch {
    pub signs: Signs,
    pub at: At,
    pub last: Instant,
    /// When the last part of the reply came.
    part: Instant,
    /// What came last was a sign that interrupted a silence.
    interrupted: bool,
    least: Duration,
}

impl Watch {
    pub fn new(signs: Signs, least: Duration) -> Watch {
        let now = Instant::now();
        Watch { signs, at: At::Before, last: now, part: now, interrupted: false, least }
    }

    /// Something came: only a sign of life, or part of the reply.
    pub fn heard(&mut self, now: Instant, sign: bool) {
        let silent = now - self.last;
        self.last = now;
        self.signs.longest_ms = self.signs.longest_ms.max(silent.as_millis() as u64);
        // Of the usual two minutes: 0.3 s are no mere jitter of the line, and
        // 5 s without a part of the reply are a silence.
        if self.interrupted && silent >= self.least / 400 {
            match self.at {
                At::Before => self.signs.before = true,
                At::Begun => self.signs.begun = true,
                At::Within => self.signs.within = true,
            }
        }
        self.interrupted = sign && now - self.part >= self.least / 24;
        if !sign {
            self.part = now;
        }
    }
}

/// Said when a server that gives signs of life gave none for `quiet`.
pub fn gone(quiet: Duration) -> ProviderError {
    ProviderError::Network(format!("the server went silent for {}, longer than it ever does (timed out)", super::whole_duration(quiet)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEAST: Duration = Duration::from_secs(120);

    fn after(watch: &mut Watch, secs: u64, sign: bool) {
        watch.heard(watch.last + Duration::from_secs(secs), sign);
    }

    #[test]
    fn only_a_silence_that_signs_interrupt_makes_a_server_known() {
        let mut watch = Watch::new(Signs::default(), LEAST);
        // Slow and silent, then a ping together with the reply, as servers
        // send it that never do again.
        after(&mut watch, 400, false);
        watch.at = At::Begun;
        for _ in 0..5 {
            after(&mut watch, 40, true);
            after(&mut watch, 0, false);
        }
        assert_eq!(watch.signs, Signs { longest_ms: 400_000, ..Signs::default() });
        assert_eq!(watch.signs.patience(At::Begun, LEAST, 0), None);

        let mut watch = Watch::new(Signs::default(), LEAST);
        after(&mut watch, 1, false);
        watch.at = At::Begun;
        after(&mut watch, 1, true);
        after(&mut watch, 1, false);
        assert_eq!(watch.signs.patience(At::Begun, LEAST, 0), None, "a sign soon after its beginning interrupts nothing");
        after(&mut watch, 32, true);
        assert_eq!(watch.signs.patience(At::Begun, LEAST, 0), None, "the reply may come with it");
        after(&mut watch, 1, false);
        assert_eq!(watch.signs, Signs { begun: true, longest_ms: 32_000, ..Signs::default() });
        for at in [At::Before, At::Begun, At::Within] {
            assert_eq!(watch.signs.patience(at, LEAST, 0), Some(Duration::from_secs(128)));
        }
        assert_eq!(watch.signs.patience(At::Begun, LEAST, 2), Some(Duration::from_secs(512)), "a wrong guess is not repeated");
    }

    #[test]
    fn signs_count_where_they_were_seen() {
        // Signs only while the reply waits: what follows may be silent.
        let waiting = Signs { before: true, ..Signs::default() };
        assert_eq!((waiting.patience(At::Before, LEAST, 0), waiting.patience(At::Within, LEAST, 0)), (Some(LEAST), None));
        // Signs only once it writes: it may read a long prompt before.
        let writing = Signs { within: true, longest_ms: 60_000, ..Signs::default() };
        assert_eq!((writing.patience(At::Before, LEAST, 0), writing.patience(At::Within, LEAST, 0)), (None, Some(Duration::from_secs(240))));
    }
}
