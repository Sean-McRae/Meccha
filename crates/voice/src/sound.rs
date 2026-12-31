//! From what the device records to what the model hears: one channel, 16 kHz.

use super::features::RATE;
use super::Level;

/// Samples in one level.
pub const LEVEL: usize = RATE / super::LEVELS_PER_SECOND;

/// Picks one channel. Averaging would halve a microphone that fills only one
/// channel, and cancel one wired in opposite phase; the strongest channel is
/// right for those and for ordinary stereo microphones alike.
#[derive(Default)]
pub struct OneChannel {
    /// Loudness of each channel over the last seconds.
    power: Vec<f32>,
    chosen: usize,
}

impl OneChannel {
    pub fn take(&mut self, sound: &[f32], channels: usize) -> Vec<f32> {
        if channels <= 1 {
            return sound.to_vec();
        }
        self.power.resize(channels, 0.0);
        for (channel, power) in self.power.iter_mut().enumerate() {
            let samples = sound.iter().skip(channel).step_by(channels);
            let (sum, n) = samples.fold((0.0, 0), |(sum, n), s| (sum + s * s, n + 1));
            *power += 0.02 * (sum / n.max(1) as f32 - *power);
        }
        // Change only for a clearly stronger one: a switch is audible.
        let best = (0..channels).max_by(|&a, &b| self.power[a].total_cmp(&self.power[b])).unwrap_or(0);
        if self.power[best] > 4.0 * self.power[self.chosen.min(channels - 1)] {
            self.chosen = best;
        }
        sound.iter().skip(self.chosen).step_by(channels).copied().collect()
    }
}

/// A windowed-sinc resampler from any rate to another ([`RATE`] unless said
/// otherwise), fed piece by piece:
/// flat to 7.2 kHz, and about 80 dB down where frequencies would fold back.
pub struct Resampler {
    /// Input samples per output sample is `step / phases`.
    step: usize,
    phases: usize,
    /// `phases` filters of `taps` weights each.
    filters: Vec<f32>,
    taps: usize,
    /// Input not consumed yet; output sample `n` starts at `at / phases`.
    input: Vec<f32>,
    at: usize,
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// The modified Bessel function of order zero, for the Kaiser window.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..40 {
        term *= (x / 2.0 / k as f64).powi(2);
        sum += term;
    }
    sum
}

impl Resampler {
    pub fn new(from: u32) -> Resampler {
        Resampler::between(from, RATE as u32)
    }

    pub fn between(from: u32, to: u32) -> Resampler {
        let (from, to) = (from.max(1) as usize, to.max(1) as usize);
        let common = gcd(from, to);
        let (step, phases) = (from / common, to / common);
        // The lower of the two rates limits what can be kept. The filter
        // passes 90% of that band and stops at its edge.
        let limit = to.min(from) as f64 / 2.0;
        let (cutoff, width) = (0.95 * limit / from as f64, 0.1 * limit / from as f64);
        // Kaiser's formulas for 80 dB.
        let (beta, taps) = (7.857, ((80.0 - 7.95) / (14.36 * width)).ceil() as usize | 1);
        let middle = (taps - 1) as f64 / 2.0;
        let mut filters = Vec::with_capacity(phases * taps);
        for phase in 0..phases {
            let shift = middle + phase as f64 / phases as f64;
            let weight = |tap: usize| {
                let x = tap as f64 - shift;
                let sinc = if x == 0.0 { 2.0 * cutoff } else { (std::f64::consts::TAU * cutoff * x).sin() / (std::f64::consts::PI * x) };
                let edge = 1.0 - (x / (middle + 1.0)).powi(2);
                sinc * bessel(beta * edge.max(0.0).sqrt()) / bessel(beta)
            };
            let row: Vec<f64> = (0..taps).map(weight).collect();
            let sum: f64 = row.iter().sum();
            filters.extend(row.iter().map(|w| (w / sum) as f32));
        }
        // Silence before the first sample, so it lands in the filter's middle.
        Resampler { step, phases, filters, taps, input: vec![0.0; taps / 2], at: 0 }
    }

    pub fn push(&mut self, sound: &[f32]) -> Vec<f32> {
        self.input.extend_from_slice(sound);
        if self.step == self.phases {
            let out = self.input.split_off(self.taps / 2);
            return out;
        }
        let mut out = Vec::with_capacity(sound.len() * self.phases / self.step + 1);
        while self.at / self.phases + self.taps <= self.input.len() {
            let (start, phase) = (self.at / self.phases, self.at % self.phases);
            let weights = &self.filters[phase * self.taps..(phase + 1) * self.taps];
            out.push(weights.iter().zip(&self.input[start..]).map(|(w, s)| w * s).sum());
            self.at += self.step;
        }
        let used = (self.at / self.phases).min(self.input.len());
        self.input.drain(..used);
        self.at -= used * self.phases;
        out
    }

    /// The last samples, still in the filter when the recording ends.
    pub fn finish(&mut self) -> Vec<f32> {
        if self.step == self.phases {
            return Vec::new();
        }
        self.push(&vec![0.0; self.taps / 2 + 1])
    }
}

/// Decibels below full scale of a stretch of sound.
pub fn decibels(sound: &[f32]) -> f32 {
    let power = sound.iter().map(|s| s * s).sum::<f32>() / sound.len().max(1) as f32;
    10.0 * (power + 1e-12).log10()
}

/// As good as clipped: this close to full scale the device has no room left.
pub const FULL: f32 = 0.99;

pub fn level(sound: &[f32], speech: bool) -> Level {
    // Room noise is near -60 dB and loud speech near -10 dB.
    let height = ((decibels(sound) + 60.0) / 50.0).clamp(0.0, 1.0);
    Level { height, speech, clipped: sound.iter().any(|s| s.abs() >= FULL) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, rate: u32, seconds: f64) -> Vec<f32> {
        (0..(rate as f64 * seconds) as usize).map(|i| (0.5 * (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin()) as f32).collect()
    }

    fn resampled(sound: &[f32], from: u32, piece: usize) -> Vec<f32> {
        let mut r = Resampler::new(from);
        let mut out: Vec<f32> = sound.chunks(piece).flat_map(|p| r.push(p)).collect();
        out.extend(r.finish());
        out
    }

    #[test]
    fn speech_frequencies_pass_unchanged_and_higher_ones_do_not_fold_back() {
        for from in [8_000, 11_025, 16_000, 22_050, 32_000, 44_100, 48_000, 96_000, 192_000] {
            let hz = 1000.0;
            let out = resampled(&tone(hz, from, 0.5), from, 441);
            let want = tone(hz, 16_000, 0.5);
            assert!(out.len().abs_diff(want.len()) <= 2, "{from}: {} samples for {}", out.len(), want.len());
            let error: Vec<f32> = out.iter().zip(&want).skip(400).take(7000).map(|(a, b)| a - b).collect();
            assert!(decibels(&error) < -60.0, "{from}: off by {:.0} dB", decibels(&error));
            if from > 20_000 {
                let folded = resampled(&tone(9_500.0, from, 0.5), from, 500);
                assert!(decibels(&folded[400..7000]) < -75.0, "{from}: 9.5 kHz left at {:.0} dB", decibels(&folded[400..7000]));
            }
        }
    }

    #[test]
    fn the_size_of_the_pieces_does_not_matter() {
        let sound = tone(440.0, 44_100, 0.3);
        assert_eq!(resampled(&sound, 44_100, 7), resampled(&sound, 44_100, 5000));
    }

    #[test]
    fn a_microphone_on_one_channel_or_in_opposite_phase_is_heard_in_full() {
        let sound = tone(300.0, 48_000, 1.0);
        let dead_left: Vec<f32> = sound.iter().flat_map(|s| [0.0, *s]).collect();
        let opposite: Vec<f32> = sound.iter().flat_map(|s| [*s, -s]).collect();
        for stereo in [dead_left, opposite] {
            let mut one = OneChannel::default();
            let out: Vec<f32> = stereo.chunks(1920).flat_map(|p| one.take(p, 2)).collect();
            assert!((decibels(&out[4800..]) - decibels(&sound)).abs() < 0.1);
        }
    }

    #[test]
    fn levels_span_quiet_rooms_to_loud_speech() {
        let at = |db: f32| level(&[10f32.powf(db / 20.0); LEVEL], true).height;
        assert_eq!(at(-70.0), 0.0);
        assert!(at(-40.0) > 0.3 && at(-20.0) > 0.7 && at(-20.0) < 0.9);
        assert!(level(&[1.0; LEVEL], true).clipped && !level(&[0.9; LEVEL], true).clipped);
    }
}
