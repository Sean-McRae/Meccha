//! Speaking faster or slower at the same pitch. The sound is taken in short
//! pieces that lie closer together or further apart than they did, each moved
//! a little to where its wave goes on from the one before (WSOLA).

pub struct Tempo {
    speed: f64,
    /// Half a piece: so much comes out at each step.
    half: usize,
    /// How far a piece may be moved, either way.
    seek: usize,
    /// What was not used up, and which sample of the whole its first one is.
    sound: Vec<f32>,
    from: usize,
    /// Where the next piece should begin, and where the last one goes on.
    next: f64,
    on: Option<usize>,
}

impl Tempo {
    pub fn new(rate: u32, speed: f32) -> Tempo {
        let ms = rate as usize / 1000;
        Tempo { speed: f64::from(speed), half: 15 * ms.max(1), seek: 8 * ms.max(1), sound: Vec::new(), from: 0, next: 0.0, on: None }
    }

    /// Takes more of the sound, gives what is ready of it.
    pub fn push(&mut self, sound: &[f32]) -> Vec<f32> {
        self.sound.extend_from_slice(sound);
        let mut out = Vec::new();
        while self.step(&mut out) {}
        out
    }

    /// The rest.
    pub fn finish(self) -> Vec<f32> {
        self.sound[(self.on.unwrap_or(0) - self.from).min(self.sound.len())..].to_vec()
    }

    fn step(&mut self, out: &mut Vec<f32>) -> bool {
        let half = self.half;
        let ideal = self.next.round() as usize;
        let on = self.on.unwrap_or(0);
        if self.from + self.sound.len() < (ideal + self.seek + 2 * half).max(on + half) {
            return false;
        }
        let place = match self.on {
            None => {
                out.extend_from_slice(&self.sound[..half]);
                0
            }
            Some(on) => {
                let goes_on = &self.sound[on - self.from..][..half];
                let best = (ideal.saturating_sub(self.seek).max(self.from)..=ideal + self.seek)
                    .map(|at| (at, alike(goes_on, &self.sound[at - self.from..][..half])))
                    .fold((ideal, f32::MIN), |best, one| if one.1 > best.1 { one } else { best })
                    .0;
                let comes = &self.sound[best - self.from..][..half];
                out.extend(goes_on.iter().zip(comes).enumerate().map(|(n, (a, b))| {
                    let part = (n as f32 + 0.5) / half as f32;
                    a * (1.0 - part) + b * part
                }));
                best
            }
        };
        self.on = Some(place + half);
        self.next += half as f64 * self.speed;
        let keep = (place + half).min((self.next.round() as usize).saturating_sub(self.seek));
        self.sound.drain(..(keep - self.from).min(self.sound.len()));
        self.from = keep;
        true
    }
}

/// How well two pieces of sound lie on each other, whatever their loudness.
fn alike(a: &[f32], b: &[f32]) -> f32 {
    let (mut both, mut own) = (0.0, 1e-9);
    for (a, b) in a.iter().zip(b).step_by(2) {
        both += a * b;
        own += b * b;
    }
    both / own.sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tone of 200 Hz with its overtones, a second and a half long.
    fn tone(rate: u32) -> Vec<f32> {
        let at = |n: u32, k: f32| (n as f32 / rate as f32 * 200.0 * k * std::f32::consts::TAU).sin() / k;
        (0..rate * 3 / 2).map(|n| 0.4 * (at(n, 1.0) + at(n, 2.0) + at(n, 3.0))).collect()
    }

    fn all(rate: u32, speed: f32, piece: usize) -> Vec<f32> {
        let mut tempo = Tempo::new(rate, speed);
        let mut out: Vec<f32> = tone(rate).chunks(piece).flat_map(|part| tempo.push(part)).collect();
        out.extend(tempo.finish());
        out
    }

    #[test]
    fn it_takes_longer_or_shorter_and_keeps_its_pitch() {
        for rate in [16_000, 24_000] {
            for speed in [0.5_f32, 0.8, 1.2, 1.7, 3.0] {
                let out = all(rate, speed, 1920);
                let (is, should) = (out.len() as f32 / rate as f32, 1.5 / speed);
                assert!((is - should).abs() < 0.08, "{speed}: {is} s instead of {should}");
                // As many waves a second as before, and none cut in two.
                let up = out.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 / is;
                assert!((up - 200.0).abs() < 8.0, "{speed}: {up} Hz");
                let leap = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
                let before = tone(rate).windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
                assert!(leap < before * 1.3, "{speed}: a leap of {leap} where there was one of {before}");
                assert_eq!(out, all(rate, speed, 77), "the size of the pieces makes no difference");
            }
        }
    }

    #[test]
    fn what_is_shorter_than_a_piece_stays() {
        let mut tempo = Tempo::new(24_000, 2.0);
        assert!(tempo.push(&[0.5; 100]).is_empty());
        assert_eq!(tempo.finish(), [0.5; 100]);
    }
}
