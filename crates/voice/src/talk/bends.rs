//! What a loudspeaker makes of a sound beside making it louder: driven hard it
//! flattens the peaks, and a cone that is far out drives less than one in the
//! middle. How much of each, this loudspeaker shows while Meccha speaks.

use std::f64::consts::PI;

use crate::features::RATE;

/// The ways to bend that are looked for.
pub(super) const WAYS: usize = 4;
/// A sound is given from so many samples before: where the cone is follows
/// from what was played before.
pub(super) const RUN: usize = 200;
/// A second later what was seen counts so much.
const KEEPS: f64 = 0.93;

#[derive(Clone, Default, PartialEq, Debug)]
pub(super) struct Bend {
    /// How much of each way there is.
    pub share: [f32; WAYS],
    /// What was seen of them so far: against each other, and against what the
    /// room leaves over.
    alike: [[f64; WAYS]; WAYS],
    left: [f64; WAYS],
}

/// What each way makes of `said`, without its first [`RUN`] samples.
pub(super) fn ways(said: &[f32]) -> [Vec<f32>; WAYS] {
    // How far the cone is out: the low notes, up to 350 Hz.
    let holds = (-2.0 * PI * 350.0 / RATE as f64).exp() as f32;
    let (mut out, mut before) = (0.0f32, 0.0f32);
    let mut ways: [Vec<f32>; WAYS] = std::array::from_fn(|_| Vec::with_capacity(said.len()));
    for (n, s) in said.iter().enumerate() {
        let next = 4.0 * (1.0 - holds).powi(2) * s + 2.0 * holds * out - holds * holds * before;
        (before, out) = (out, next);
        if n >= RUN {
            for (way, sound) in ways.iter_mut().zip([8.0 * s * s.abs(), 50.0 * s * s * s, s * out, s * out * out]) {
                way.push(sound);
            }
        }
    }
    ways
}

impl Bend {
    /// `said` as the loudspeaker plays it, without its first [`RUN`] samples.
    pub fn bends(&self, said: &[f32]) -> Vec<f32> {
        let mut sound = said[RUN..].to_vec();
        if self.share != [0.0; WAYS] {
            for (way, share) in ways(said).iter().zip(self.share) {
                sound.iter_mut().zip(way).for_each(|(s, w)| *s += share * w);
            }
        }
        sound
    }

    /// `ways` came through the room like this, and `left` is what was heard
    /// beside the voice as it is; `weight` of each sample, and how much was
    /// heard in all.
    pub fn learn(&mut self, ways: &[Vec<f32>; WAYS], left: &[f32], weight: &[f32], all: f64) {
        let of = |a: &[f32], b: &[f32]| a.iter().zip(b).zip(weight).map(|((a, b), w)| f64::from(*a) * f64::from(*b) * f64::from(*w)).sum::<f64>() / all;
        for (n, way) in ways.iter().enumerate() {
            for (m, other) in ways.iter().enumerate() {
                self.alike[n][m] = self.alike[n][m] * KEEPS + of(way, other);
            }
            self.left[n] = self.left[n] * KEEPS + of(way, left);
        }
        let mut alike = self.alike;
        (0..WAYS).for_each(|n| alike[n][n] = alike[n][n] * 1.01 + 1e-9);
        let share = solve(alike, self.left);
        if share.iter().all(|s| s.is_finite()) {
            self.share = share.map(|s| s as f32);
        }
    }

    pub fn numbers(&self) -> Vec<f32> {
        self.share.iter().copied().chain(self.alike.iter().flatten().chain(&self.left).map(|n| *n as f32)).collect()
    }

    /// See [`Bend::numbers`].
    pub fn of(numbers: &[f32]) -> Bend {
        let mut numbers = numbers.iter().copied();
        let mut next = || numbers.next().unwrap_or(0.0);
        let share = std::array::from_fn(|_| next());
        let alike = std::array::from_fn(|_| std::array::from_fn(|_| f64::from(next())));
        Bend { share, alike, left: std::array::from_fn(|_| f64::from(next())) }
    }
}

/// What times `by` gives `is`; `by` has its strongest numbers in the middle.
fn solve(mut by: [[f64; WAYS]; WAYS], mut is: [f64; WAYS]) -> [f64; WAYS] {
    for n in 0..WAYS {
        for m in n + 1..WAYS {
            let times = by[m][n] / by[n][n];
            (n..WAYS).for_each(|k| by[m][k] -= times * by[n][k]);
            is[m] -= times * is[n];
        }
    }
    for n in (0..WAYS).rev() {
        is[n] = (is[n] - (n + 1..WAYS).map(|k| by[n][k] * is[k]).sum::<f64>()) / by[n][n];
    }
    is
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_learns_how_a_loudspeaker_bends() {
        let mut seed = 5u32;
        let mut dice = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 23) as f32 - 1.0
        };
        let said: Vec<f32> = (0..RATE).map(|_| 0.3 * dice()).collect();
        let real = Bend { share: [-0.1, 0.02, -0.4, -0.2], ..Bend::default() };
        let heard = real.bends(&said);
        let left: Vec<f32> = heard.iter().zip(&said[RUN..]).map(|(h, s)| h - s).collect();
        let mut bend = Bend::default();
        assert_eq!(bend.bends(&said), &said[RUN..]);
        for _ in 0..30 {
            bend.learn(&ways(&said), &left, &vec![1.0; left.len()], said.len() as f64);
        }
        let off = bend.bends(&said).iter().zip(&heard).map(|(b, h)| (b - h).powi(2)).sum::<f32>();
        let all = left.iter().map(|l| l * l).sum::<f32>();
        assert!(off < all * 0.01, "{bend:?}: {off} of {all}");
        assert_eq!(Bend::of(&bend.numbers()).share, bend.share);
    }
}
