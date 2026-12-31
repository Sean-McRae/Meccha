//! Several sounds, each with a beginning and an end, brought onto one clock
//! and added up. Where nothing plays the clock goes on in silence.

use crate::{CHANNELS, RATE};
use meccha_voice::sound::Resampler;
use std::collections::HashMap;
use std::time::Duration;

/// A stream that has said nothing for so long is resting: nobody waits for it.
const RESTING: f64 = 0.15;
/// When all rest, silence is given up to this long before now: what was
/// played last may still be on its way.
const LATE: f64 = 0.1;
/// More than this ahead of the clock is no longer sound as it is played.
const AHEAD: f64 = 5.0;

struct Stream {
    /// Where its next sample goes, in frames since the beginning.
    at: u64,
    heard: f64,
    /// To [`RATE`], one for each channel; none when it has it already.
    rate: u32,
    change: Vec<Resampler>,
}

#[derive(Default)]
pub struct Mixer {
    streams: HashMap<u64, Stream>,
    /// Interleaved, from frame `given` on.
    sum: Vec<f32>,
    given: u64,
}

fn frame(seconds: f64) -> u64 {
    (seconds.max(0.0) * RATE as f64) as u64
}

impl Mixer {
    /// `now`: the time since the beginning, always by the same clock.
    pub fn add(&mut self, stream: u64, rate: u32, channels: usize, sound: &[f32], now: Duration) {
        let (channels, now) = (channels.max(1), now.as_secs_f64());
        let given = self.given;
        let stream = self.streams.entry(stream).or_insert_with(|| Stream { at: 0, heard: f64::NEG_INFINITY, rate: 0, change: Vec::new() });
        if stream.rate != rate {
            stream.rate = rate;
            stream.change = if rate == RATE { Vec::new() } else { vec![Resampler::between(rate, RATE), Resampler::between(rate, RATE)] };
        }
        let side = |c: usize| -> Vec<f32> { sound.chunks_exact(channels).map(|f| f[c.min(channels - 1)]).collect() };
        let mut sides = [side(0), side(1)];
        for (side, change) in sides.iter_mut().zip(&mut stream.change) {
            *side = change.push(side);
        }
        let frames = sides[0].len().min(sides[1].len()) as u64;
        // One that begins, or goes on after a rest, was played just now.
        let just_now = frame(now).saturating_sub(frames).max(given);
        if now - stream.heard > RESTING && stream.at < just_now || stream.at < given {
            stream.at = just_now;
        }
        stream.heard = now;
        if stream.at > frame(now + AHEAD) {
            return;
        }
        let from = (stream.at - given) as usize * CHANNELS;
        let to = from + frames as usize * CHANNELS;
        if self.sum.len() < to {
            self.sum.resize(to, 0.0);
        }
        for (n, both) in self.sum[from..to].chunks_exact_mut(CHANNELS).enumerate() {
            both[0] += sides[0][n];
            both[1] += sides[1][n];
        }
        stream.at += frames;
    }

    /// A stream that has ended.
    pub fn remove(&mut self, stream: u64) {
        self.streams.remove(&stream);
    }

    /// What is complete by now, each moment once.
    pub fn take(&mut self, now: Duration) -> Vec<f32> {
        let now = now.as_secs_f64();
        let awake = self.streams.values().filter(|s| now - s.heard <= RESTING).map(|s| s.at).min();
        let until = awake.unwrap_or(frame(now - LATE)).min(frame(now)).max(self.given);
        let want = (until - self.given) as usize * CHANNELS;
        if self.sum.len() < want {
            self.sum.resize(want, 0.0);
        }
        self.given = until;
        self.sum.drain(..want).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKET: usize = 960;

    fn at(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn silence_passes_by_the_clock_and_sound_lands_where_it_was_played() {
        let mut mixer = Mixer::default();
        let mut all = Vec::new();
        for ms in (20..=3000).step_by(20) {
            // One plays from 1.0 to 2.0 s, another from 1.5 to 2.5 s.
            if ms > 1000 && ms <= 2000 {
                mixer.add(1, RATE, 2, &[0.25; PACKET * 2], at(ms));
            }
            if ms > 1500 && ms <= 2500 {
                mixer.add(2, RATE, 1, &[0.5; PACKET], at(ms));
            }
            all.extend(mixer.take(at(ms)));
        }
        let level = |s: f64| all[(s * RATE as f64) as usize * 2];
        let heard = [0.5, 1.2, 1.7, 2.2, 2.7].map(level);
        assert_eq!(heard, [0.0, 0.25, 0.75, 0.5, 0.0]);
        let first = all.iter().position(|s| *s != 0.0).unwrap() / 2;
        assert!(first.abs_diff(RATE as usize) < 1000, "began at frame {first}");
        assert!((all.len() / 2).abs_diff((2.9 * RATE as f64) as usize) <= PACKET);
        let gaps = all[RATE as usize * 2 + 2000..RATE as usize * 4 - 2000].iter().filter(|s| **s == 0.0).count();
        assert_eq!(gaps, 0, "a steady sound has no holes");
    }

    /// Packets that come in heaps, and a clock of the sound card that is a
    /// little slow: not one sample is lost or put in between.
    #[test]
    fn late_packets_leave_no_holes() {
        let mut mixer = Mixer::default();
        let (mut sent, mut all) = (0u32, Vec::new());
        for ms in (10..=20_000u64).step_by(10) {
            let due = (ms as f64 * 47.99) as u32 / PACKET as u32;
            let heap = !(ms / 10).is_multiple_of(11);
            while !heap && sent < due {
                let part: Vec<f32> = (0..PACKET as u32).map(|i| (sent * PACKET as u32 + i + 1) as f32).collect();
                mixer.add(1, RATE, 1, &part, at(ms));
                sent += 1;
            }
            all.extend(mixer.take(at(ms)));
        }
        let heard: Vec<f32> = all.chunks(2).map(|f| f[0]).skip_while(|s| *s == 0.0).collect();
        assert!(heard.len() > 900_000);
        assert!(heard.windows(2).all(|w| w[1] == w[0] + 1.0));
        assert!(mixer.sum.len() < RATE as usize);
    }

    #[test]
    fn other_rates_are_brought_to_one() {
        let mut mixer = Mixer::default();
        let mut all = Vec::new();
        for n in 0..100 {
            let part: Vec<f32> = (0..441).flat_map(|i| [((n * 441 + i) as f32 * 1000.0 * std::f32::consts::TAU / 44_100.0).sin(); 2]).collect();
            mixer.add(7, 44_100, 2, &part, at(10 * (n as u64 + 1)));
            all.extend(mixer.take(at(10 * (n as u64 + 1))));
        }
        let left: Vec<f32> = all.chunks(2).map(|f| f[0]).skip(9_600).take(24_000).collect();
        let turns = left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((499..=501).contains(&turns), "{turns} waves in half a second");
    }
}
