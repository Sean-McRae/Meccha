//! Sound as it comes, from anywhere but a file: heard piece by piece, and at
//! any moment told as the same facts and the same picture as a file's.

use crate::sheet::{self, Strip};
use crate::sound::{Ear, Heard};
use crate::Trace;

/// Takes sound in. What it keeps grows with the length: begin a new one for
/// each stretch of something long.
pub struct Hearing(Ear);

impl Hearing {
    /// `seconds`: about how much it will hear; beyond ten minutes it looks
    /// less closely.
    pub fn new(rate: u32, channels: usize, seconds: f64) -> Hearing {
        Hearing(Ear::new(rate, channels, seconds))
    }

    /// Whole frames of interleaved samples.
    pub fn hear(&mut self, samples: &[f32]) {
        self.0.hear(samples);
    }

    pub fn finish(self) -> Result<Sounds, String> {
        self.0.finish().map(Sounds)
    }
}

/// What was heard in one stretch.
pub struct Sounds(Heard);

impl Sounds {
    pub fn seconds(&self) -> f64 {
        self.0.seconds
    }

    /// Nothing but silence.
    pub fn mute(&self) -> bool {
        self.0.mute()
    }

    /// How loud it is to a listener (LUFS); `None` when next to nothing is heard.
    pub fn loudness(&self) -> Option<f32> {
        self.0.lufs
    }

    /// Beats a minute and how clear they are, 0 to 1.
    pub fn beat(&self) -> Option<(f32, f32)> {
        self.0.tempo
    }

    /// Where nothing is heard for a quarter of a second or more.
    pub fn silent(&self) -> &[(f64, f64)] {
        &self.0.silent
    }

    /// How many sounds start in it.
    pub fn starts(&self) -> usize {
        self.0.hits.len()
    }

    /// Level between two times, in dB below full.
    pub fn level(&self, from: f64, to: f64) -> f32 {
        self.0.mean(from, to)
    }

    /// Everything measured, as text. `from`: the time it began at.
    pub fn facts(&self, from: f64) -> String {
        self.0.facts(from)
    }

    /// To tell another time what is different.
    pub fn trace(&self, from: f64) -> Trace {
        Trace::of(&self.0, from)
    }

    /// The waveform and the spectrum as one PNG; `None` for silence.
    pub fn picture(&self, from: f64) -> Result<Option<Vec<u8>>, String> {
        if self.0.mute() {
            return Ok(None);
        }
        let strip = Strip { heard: &self.0, name: "", from, span: self.0.seconds, marks: Vec::new(), top: self.0.top, peak: 10f32.powf(self.0.peak / 20.0) };
        sheet::draw(Vec::new(), sheet::grid(1, (1, 1), None, 0, 1), &[strip]).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sound_in_pieces_is_told_as_a_file_would_be() {
        // A second of 440 Hz, half a second of nothing, a second of 880 Hz.
        let sound: Vec<f32> = (0..40_000).map(|i| {
            let hz = match i { 0..16_000 => 440.0, 16_000..24_000 => 0.0, _ => 880.0 };
            (i as f32 * hz * std::f32::consts::TAU / 16_000.0).sin() * 0.3
        }).collect();
        let mut hearing = Hearing::new(16_000, 1, 60.0);
        sound.chunks(700).for_each(|p| hearing.hear(p));
        let heard = hearing.finish().unwrap();
        assert!((heard.seconds() - 2.5).abs() < 0.001 && !heard.mute());
        assert!(heard.silent().len() == 1 && (heard.silent()[0].0 - 1.0).abs() < 0.03, "{:?}", heard.silent());
        let facts = heard.facts(10.0);
        assert!(facts.contains("Hz A4") && facts.contains("Hz A5") && facts.contains("Silence: 1"), "{facts}");
        assert!(heard.picture(10.0).unwrap().is_some_and(|p| p.starts_with(b"\x89PNG")));
        let mut nothing = Hearing::new(16_000, 1, 1.0);
        nothing.hear(&[0.0; 16_000]);
        assert!(nothing.finish().unwrap().picture(0.0).unwrap().is_none());
    }
}
