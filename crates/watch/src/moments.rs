//! What happens in a sound, told while it happens: it starts, stops, holds a
//! tone, gets louder or quieter, moves to a side, or is one that was heard
//! before. Each is known after 15 to 45 ms of sound; only a low tone with
//! many overtones, which a voice has too, takes about 110.

use crate::sound::{db, Fft};
use std::collections::VecDeque;

/// Frames a second, each of a left and a right sample.
pub const RATE: usize = 48_000;
/// It is looked at in steps of 5 ms.
const HOP: usize = RATE / 200;
/// The stretch whose pitches are looked at, 21 ms.
const SIZE: usize = 1024;
/// Above the first a listener hears something, below the second nothing.
const HEARD: f32 = -55.0;
const GONE: f32 = -58.0;
/// So many steps of nothing are an end.
const REST: usize = 6;
/// Two sounds are held against each other by their first 40 ms.
const HEAD: usize = RATE / 25;
const LONG: usize = 4096;
/// Up to 6 kHz: above that, half a sample of difference is too much.
const TOP: usize = 6_000 * LONG / RATE;
/// So alike are two that are the same.
const SAME: f32 = 0.93;
/// Different sounds that are remembered; the one not heard for longest goes.
const KNOWN: usize = 500;
/// So many times stronger than the pitches around it is a tone.
const STANDS_OUT: f32 = 60.0;
/// Steps for which a tone holds before it is one: a clear one, and one with
/// overtones close by.
const CLEAR: usize = 4;
const VOICED: usize = 20;
/// Steps for which a change stays before it is one.
const HOLD: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// After silence. The level is in dB below full.
    Starts { level: f32, side: Side },
    Stops { lasted: f64 },
    /// One tone or several at once, in Hz; also on top of other sound.
    Tone { hz: Vec<f32> },
    Louder { by: f32, level: f32 },
    Quieter { by: f32, level: f32 },
    Moves { to: Side },
    /// The sound that starts here started before, `first` at that time.
    Again { first: f64, times: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Moment {
    /// Seconds since the first sample.
    pub at: f64,
    pub what: What,
}

/// A pitch that is followed from step to step.
struct Track {
    hz: f32,
    bin: usize,
    power: f32,
    /// Steps it was there, when it came, and steps it was missing since.
    steps: usize,
    came: f64,
    missing: usize,
    told: bool,
    voiced: bool,
    /// The latest pitches, and the levels with them in dB.
    seen: VecDeque<(f32, f32)>,
}

impl Track {
    /// It holds its pitch; one that may be a voice, its level too.
    fn holds(&self) -> bool {
        // The first looks only see part of it.
        let (steps, early) = if self.voiced { (VOICED, 3) } else { (CLEAR, 1) };
        if self.steps < steps {
            return false;
        }
        let last = self.seen.len().saturating_sub(steps - early);
        let range = |values: &mut dyn Iterator<Item = f32>| values.fold((f32::MAX, f32::MIN), |(low, high), v| (low.min(v), high.max(v)));
        let pitch = range(&mut self.seen.iter().skip(last).map(|s| s.0));
        let level = range(&mut self.seen.iter().skip(last + early).map(|s| s.1));
        pitch.1 - pitch.0 < (self.hz * 0.006).max(6.0) && (!self.voiced || level.1 - level.0 < 1.5)
    }
}

/// A value that mostly stays where it is.
#[derive(Default)]
struct Steady {
    past: VecDeque<f32>,
    /// Steps it has been far off, below zero for lower.
    off: i32,
}

impl Steady {
    /// How far off the new value is, once it stays there. What sways by
    /// itself, as a voice does, has to go further.
    fn next(&mut self, value: f32) -> Option<f32> {
        let old = self.past.len().saturating_sub(HOLD + 2);
        if old >= 50 {
            let mut sorted: Vec<f32> = self.past.iter().take(old).copied().collect();
            sorted.sort_by(f32::total_cmp);
            let sways = (sorted[old * 9 / 10] - sorted[old / 10]) / 2.0;
            let by = value - sorted[old / 2];
            let far = by.abs() >= (3.0 * sways + 3.0).max(6.0) && (self.off == 0 || (self.off > 0) == (by > 0.0));
            self.off = if far { self.off + if by > 0.0 { 1 } else { -1 } } else { 0 };
            if self.off.unsigned_abs() as usize >= HOLD {
                *self = Steady::default();
                return Some(by);
            }
        }
        self.past.push_back(value);
        if self.past.len() > 200 {
            self.past.pop_front();
        }
        None
    }
}

/// How a sound begins, to know it again.
struct Known {
    /// Up to [`TOP`], together of strength 1.
    wave: Vec<(f32, f32)>,
    /// The same in short: how strong its pitches are.
    shape: Vec<f32>,
    first: f64,
    last: f64,
    times: u32,
}

pub struct Moments {
    /// What does not fill a step yet.
    rest: Vec<f32>,
    left: Vec<f32>,
    right: Vec<f32>,
    fft: Fft,
    long: Fft,
    hann: Vec<f32>,
    steps: u64,
    /// Something is heard, since when, and whether that was told.
    on: bool,
    began: f64,
    told: bool,
    side: Side,
    /// Steps of nothing.
    quiet: usize,
    /// Left and right power of the step before.
    before: (f32, f32),
    /// The beginning of this sound, until it is long enough, and how much
    /// of it is not the sound yet.
    head: Option<(Vec<f32>, usize)>,
    past: VecDeque<Vec<f32>>,
    tracks: Vec<Track>,
    level: Steady,
    lean: Steady,
    known: Vec<Known>,
}

impl Default for Moments {
    fn default() -> Moments {
        Moments {
            rest: Vec::new(),
            left: vec![0.0; SIZE],
            right: vec![0.0; SIZE],
            fft: Fft::new(SIZE),
            long: Fft::new(LONG),
            hann: (0..SIZE).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos()).collect(),
            steps: 0,
            on: false,
            began: 0.0,
            told: false,
            side: Side::Middle,
            quiet: 0,
            before: (0.0, 0.0),
            head: None,
            past: VecDeque::new(),
            tracks: Vec::new(),
            level: Steady::default(),
            lean: Steady::default(),
            known: Vec::new(),
        }
    }
}

fn side(lean: f32) -> Side {
    match lean {
        l if l > 3.0 => Side::Left,
        l if l < -3.0 => Side::Right,
        _ => Side::Middle,
    }
}

impl Moments {
    /// Whole frames at [`RATE`]: what happened in them.
    pub fn hear(&mut self, sound: &[f32]) -> Vec<Moment> {
        let mut out = Vec::new();
        self.rest.extend_from_slice(sound);
        let rest = std::mem::take(&mut self.rest);
        let mut steps = rest.chunks_exact(HOP * 2);
        for step in &mut steps {
            self.step(step, &mut out);
        }
        self.rest = steps.remainder().to_vec();
        out
    }

    fn step(&mut self, step: &[f32], out: &mut Vec<Moment>) {
        let from = self.steps as f64 * HOP as f64 / RATE as f64;
        self.steps += 1;
        let now = self.steps as f64 * HOP as f64 / RATE as f64;
        for (all, channel) in [(&mut self.left, 0), (&mut self.right, 1)] {
            all.drain(..HOP);
            all.extend(step.chunks_exact(2).map(|f| if f[channel].is_finite() { f[channel].clamp(-1.0, 1.0) } else { 0.0 }));
        }
        let power = |all: &[f32]| all[SIZE - HOP..].iter().map(|s| s * s).sum::<f32>() / HOP as f32;
        let this = (power(&self.left), power(&self.right));
        // Two steps together: one is shorter than a wave of a low sound.
        let both = ((self.before.0 + this.0) / 2.0, (self.before.1 + this.1) / 2.0);
        self.before = this;
        let one = db((this.0 + this.1) / 2.0);
        let level = db((both.0 + both.1) / 2.0);
        let lean = (db(both.0) - db(both.1)).clamp(-30.0, 30.0);
        if self.on {
            self.quiet = if one < GONE { self.quiet + 1 } else { 0 };
        } else if one > HEARD {
            let new = SIZE - HOP;
            let heard = 10f32.powf(HEARD / 20.0);
            let skip = (0..HOP).find(|i| self.left[new + i].abs().max(self.right[new + i].abs()) >= heard).unwrap_or(0);
            self.on = true;
            self.told = false;
            self.quiet = 0;
            self.began = from + skip as f64 / RATE as f64;
            self.head = Some((Vec::with_capacity(HEAD + 2 * HOP), skip));
        }
        if !self.on {
            return;
        }
        let starts = Moment { at: self.began, what: What::Starts { level, side: side(lean) } };
        if !self.told && now - self.began >= 0.0125 {
            self.told = true;
            self.side = side(lean);
            out.push(starts.clone());
        }
        if let Some((head, skip)) = &mut self.head {
            head.extend(self.left[SIZE - HOP..].iter().zip(&self.right[SIZE - HOP..]).map(|(l, r)| l + r));
            if head.len() >= HEAD + *skip {
                let head = head[*skip..*skip + HEAD].to_vec();
                self.head = None;
                out.extend(self.again(&head));
            }
        }
        if self.quiet >= REST {
            if !self.told {
                out.push(starts);
            }
            let at = now - (REST * HOP) as f64 / RATE as f64;
            out.push(Moment { at, what: What::Stops { lasted: (at - self.began).max(0.0) } });
            self.on = false;
            self.head = None;
            self.past.clear();
            self.tracks.clear();
            (self.level, self.lean) = Default::default();
            return;
        }
        out.extend(self.tone(now));
        if self.quiet == 0 && now - self.began > 0.05 {
            let at = now - (HOLD * HOP) as f64 / RATE as f64;
            if let Some(by) = self.level.next(level) {
                out.push(Moment { at, what: if by > 0.0 { What::Louder { by, level } } else { What::Quieter { by: -by, level } } });
            }
            if self.lean.next(lean).is_some() && side(lean) != self.side {
                self.side = side(lean);
                out.push(Moment { at, what: What::Moves { to: self.side } });
            }
        }
    }

    /// Tones that are new in this step.
    fn tone(&mut self, now: f64) -> Option<Moment> {
        // Both channels in one go: the real and the imaginary part.
        let mut re: Vec<f32> = self.left.iter().zip(&self.hann).map(|(s, w)| s * w).collect();
        let mut im: Vec<f32> = self.right.iter().zip(&self.hann).map(|(s, w)| s * w).collect();
        self.fft.run(&mut re, &mut im);
        let scale = 8.0 / (SIZE * SIZE) as f32 / 1.5;
        let power: Vec<f32> = (0..SIZE / 2)
            .map(|k| if k == 0 { 0.0 } else { (re[k] * re[k] + im[k] * im[k] + re[SIZE - k] * re[SIZE - k] + im[SIZE - k] * im[SIZE - k]) * scale })
            .collect();
        let most = power[3..].iter().copied().fold(0.0, f32::max);
        for track in &mut self.tracks {
            track.missing += 1;
        }
        for k in 3..16_000 * SIZE / RATE {
            let (l, m, r) = (power[k - 1], power[k], power[k + 1]);
            if m <= l || m < r || db(m) < -50.0 || m < most / 300.0 {
                continue;
            }
            // The true top lies between the steps of the spectrum: how much
            // the higher neighbour has of it says where, exactly so for this
            // window.
            let part = (l.max(r) / m).sqrt();
            let off = ((2.0 * part - 1.0) / (part + 1.0)).clamp(0.0, 0.5);
            let place = k as f32 + if r > l { off } else { -off };
            let (mut near, mut over) = (0.0f32, 0.0f32);
            for other in (k.saturating_sub(9)..=k + 9).filter(|o| *o > 0 && o.abs_diff(k) >= 4 && *o < SIZE / 2) {
                let times = other as f32 / place;
                let overtone = times > 1.5 && (times - times.round()).abs() * place < 2.6;
                let most = if overtone { &mut over } else { &mut near };
                *most = power[other].max(*most);
            }
            if m < near * STANDS_OUT {
                continue;
            }
            let hz = place * RATE as f32 / SIZE as f32;
            let voiced = m < over * STANDS_OUT;
            // `missing` is zero for those that were found in this step.
            let at = match self.tracks.iter().position(|t| t.missing > 0 && (t.hz - hz).abs() < (hz * 0.012).max(10.0)) {
                Some(at) => at,
                None => {
                    self.tracks.push(Track { hz, bin: k, power: m, steps: 0, came: now, missing: 1, told: false, voiced, seen: VecDeque::new() });
                    self.tracks.len() - 1
                }
            };
            let track = &mut self.tracks[at];
            (track.hz, track.bin, track.power, track.missing) = (hz, k, m, 0);
            track.steps += 1;
            track.voiced |= voiced;
            track.seen.push_back((hz, db(m)));
            if track.seen.len() > VOICED + 4 {
                track.seen.pop_front();
            }
        }
        self.tracks.retain(|t| t.missing <= 2);
        let mut fresh: Vec<(f32, f64)> = Vec::new();
        if self.tracks.iter().any(|t| !t.told && t.holds()) {
            // It was there before, only not alone: not new.
            let past = &self.past;
            let new = |t: &Track| past.iter().take(past.len().saturating_sub(t.steps + 3)).all(|p| p[t.bin - 2..=t.bin + 2].iter().all(|v| *v <= t.power / 10.0));
            for track in &mut self.tracks {
                let ready = !track.told && (track.holds() || !track.voiced && track.steps + 1 >= CLEAR);
                if ready && new(&*track) {
                    fresh.push((track.hz, track.came));
                }
                track.told |= ready;
            }
        }
        self.past.push_back(power);
        if self.past.len() > 48 {
            self.past.pop_front();
        }
        fresh.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut hz: Vec<f32> = Vec::new();
        for (one, _) in &fresh {
            // Overtones belong to the lowest.
            if !hz.iter().any(|low| ((one / low) - (one / low).round()).abs() < 0.02 * one / low) {
                hz.push(*one);
            }
        }
        // Seen once most of the stretch was filled with it.
        let came = fresh.iter().map(|f| f.1).fold(f64::MAX, f64::min) - 0.014;
        (!hz.is_empty()).then(|| Moment { at: came.max(self.began), what: What::Tone { hz } })
    }

    /// Whether what starts now started before; remembers it.
    fn again(&mut self, head: &[f32]) -> Option<Moment> {
        let (mut re, mut im) = (vec![0.0f32; LONG], vec![0.0f32; LONG]);
        re[..HEAD].copy_from_slice(head);
        self.long.run(&mut re, &mut im);
        let all = (1..TOP).map(|k| 2.0 * (re[k] * re[k] + im[k] * im[k])).sum::<f32>().sqrt();
        if all < 1e-3 {
            return None;
        }
        let wave: Vec<(f32, f32)> = (0..TOP).map(|k| if k == 0 { (0.0, 0.0) } else { (re[k] / all, im[k] / all) }).collect();
        let shape: Vec<f32> = wave.chunks(8).map(|part| part.iter().map(|w| w.0 * w.0 + w.1 * w.1).sum()).collect();
        let mut best = (0.0f32, 0usize);
        for (n, one) in self.known.iter().enumerate() {
            let sum = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
            if sum(&shape, &one.shape) < 0.7 * (sum(&shape, &shape) * sum(&one.shape, &one.shape)).sqrt() {
                continue;
            }
            // One against the other at every shift, by way of the spectrum.
            re.fill(0.0);
            im.fill(0.0);
            for k in 1..TOP {
                let ((r, i), (u, v)) = (wave[k], one.wave[k]);
                (re[k], im[k]) = (r * u + i * v, r * v - i * u);
                (re[LONG - k], im[LONG - k]) = (re[k], -im[k]);
            }
            self.long.run(&mut re, &mut im);
            let shift = RATE / 100;
            let like = re[..shift].iter().chain(&re[LONG - shift..]).fold(0.0f32, |m, v| m.max(v.abs()));
            if like > best.0 {
                best = (like, n);
            }
        }
        if best.0 >= SAME {
            let one = &mut self.known[best.1];
            one.times += 1;
            one.last = self.began;
            return Some(Moment { at: self.began, what: What::Again { first: one.first, times: one.times } });
        }
        if self.known.len() >= KNOWN {
            if let Some(oldest) = (0..self.known.len()).min_by(|a, b| self.known[*a].last.total_cmp(&self.known[*b].last)) {
                self.known.swap_remove(oldest);
            }
        }
        self.known.push(Known { wave, shape, first: self.began, last: self.began, times: 1 });
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(seconds: f64) -> usize {
        (seconds * RATE as f64).round() as usize
    }

    fn nothing(seconds: f64) -> Vec<f32> {
        vec![0.0; frames(seconds)]
    }

    fn tone(hz: f32, seconds: f64, loud: f32) -> Vec<f32> {
        (0..frames(seconds)).map(|i| loud * (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin()).collect()
    }

    /// The same for the same `seed`.
    fn noise(seconds: f64, loud: f32, mut seed: u32) -> Vec<f32> {
        let next = |_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            loud * ((seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0)
        };
        (0..frames(seconds)).map(next).collect()
    }

    /// Plays both sides, and gives what happened with the milliseconds of
    /// sound it took to know it.
    fn played(left: &[f32], right: &[f32]) -> Vec<(Moment, f64)> {
        let mut moments = Moments::default();
        let mut out = Vec::new();
        for (n, (l, r)) in left.chunks(100).zip(right.chunks(100)).enumerate() {
            let sound: Vec<f32> = l.iter().zip(r).flat_map(|(l, r)| [*l, *r]).collect();
            let now = (n * 100 + l.len()) as f64 / RATE as f64;
            out.extend(moments.hear(&sound).into_iter().map(|m| (m.clone(), (now - m.at) * 1000.0)));
        }
        out
    }

    fn quick(all: &[(Moment, f64)]) {
        for (moment, took) in all {
            assert!((0.0..46.0).contains(took), "{moment:?} was known after {took:.0} ms");
        }
    }

    #[test]
    fn beeps_are_told_with_their_pitch_and_known_again() {
        let sound = [nothing(0.503), tone(880.0, 0.2, 0.2), nothing(0.3), tone(880.0, 0.2, 0.1), nothing(0.3), tone(440.0, 0.1, 0.2), nothing(0.2)].concat();
        let all = played(&sound, &sound);
        quick(&all);
        let starts: Vec<f64> = all.iter().filter(|m| matches!(m.0.what, What::Starts { side: Side::Middle, .. })).map(|m| m.0.at).collect();
        assert_eq!(starts.len(), 3, "{all:?}");
        assert!((starts[0] - 0.503).abs() < 0.002 && (starts[1] - 1.003).abs() < 0.002, "{starts:?}");
        let pitches: Vec<f32> = all.iter().filter_map(|m| if let What::Tone { hz } = &m.0.what { Some(hz[..].iter().copied().fold(0.0, f32::max)) } else { None }).collect();
        assert_eq!(pitches.len(), 3, "{all:?}");
        assert!(pitches.iter().zip([880.0, 880.0, 440.0]).all(|(p, hz)| (p - hz).abs() < 0.6), "{pitches:?}");
        let again: Vec<&What> = all.iter().map(|m| &m.0.what).filter(|w| matches!(w, What::Again { .. })).collect();
        assert!(matches!(again[..], [What::Again { times: 2, first }] if (first - 0.503).abs() < 0.002), "{again:?}");
        let lasted: Vec<f64> = all.iter().filter_map(|m| if let What::Stops { lasted } = m.0.what { Some(lasted) } else { None }).collect();
        assert!(lasted.len() == 3 && (lasted[0] - 0.2).abs() < 0.006 && (lasted[2] - 0.1).abs() < 0.006, "{lasted:?}");
    }

    #[test]
    fn a_beep_is_heard_through_other_sound_and_two_pitches_are_two() {
        let mut sound = noise(3.0, 0.05, 7);
        for (at, s) in tone(1000.0, 0.3, 0.05).into_iter().enumerate() {
            sound[frames(1.5) + at] += s;
        }
        let all = played(&sound, &sound);
        let tones: Vec<&(Moment, f64)> = all.iter().filter(|m| matches!(m.0.what, What::Tone { .. })).collect();
        assert_eq!(tones.len(), 1, "{all:?}");
        assert!((tones[0].0.at - 1.5).abs() < 0.02 && tones[0].1 < 50.0, "{tones:?}");
        let two: Vec<f32> = tone(697.0, 0.2, 0.1).iter().zip(tone(1209.0, 0.2, 0.1)).map(|(a, b)| a + b).collect();
        let sound = [nothing(0.4), two, nothing(0.1)].concat();
        let all = played(&sound, &sound);
        assert!(all.iter().any(|m| matches!(&m.0.what, What::Tone { hz } if hz.len() == 2 && (hz[0] - 697.0).abs() < 1.0 && (hz[1] - 1209.0).abs() < 1.0)), "{all:?}");
    }

    #[test]
    fn louder_quieter_and_the_side_are_told_once() {
        let sound = [tone(300.0, 1.0, 0.05), tone(300.0, 1.0, 0.1), tone(300.0, 1.0, 0.03), nothing(0.1)].concat();
        let all = played(&sound, &sound);
        quick(&all);
        let changes: Vec<(i32, i32)> = all.iter().filter_map(|m| match m.0.what {
            What::Louder { by, .. } => Some(((m.0.at * 10.0).round() as i32, by.round() as i32)),
            What::Quieter { by, .. } => Some(((m.0.at * 10.0).round() as i32, -by.round() as i32)),
            _ => None,
        }).collect();
        assert_eq!(changes, [(10, 6), (20, -10)], "{all:?}");
        let (loud, soft) = (noise(1.0, 0.1, 3), noise(1.0, 0.01, 4));
        let all = played(&[loud.clone(), soft.clone()].concat(), &[soft, loud].concat());
        quick(&all);
        assert!(matches!(all[0].0.what, What::Starts { side: Side::Left, .. }), "{all:?}");
        let moves: Vec<&Moment> = all.iter().map(|m| &m.0).filter(|m| matches!(m.what, What::Moves { .. })).collect();
        assert!(matches!(moves[..], [Moment { at, what: What::Moves { to: Side::Right } }] if (at - 1.0).abs() < 0.02), "{all:?}");
    }

    /// The same clap softer is the same, another one is not.
    #[test]
    fn a_sound_without_a_pitch_is_known_again_too() {
        let clap = |seed, loud| noise(0.15, loud, seed).into_iter().enumerate().map(|(i, s)| s * (-(i as f32) / 2000.0).exp()).collect::<Vec<f32>>();
        let sound = [nothing(0.31), clap(1, 0.3), nothing(0.4), clap(2, 0.3), nothing(0.4033), clap(1, 0.15), nothing(0.2)].concat();
        let all = played(&sound, &sound);
        quick(&all);
        let again: Vec<&Moment> = all.iter().map(|m| &m.0).filter(|m| matches!(m.what, What::Again { .. })).collect();
        assert!(matches!(again[..], [Moment { at, what: What::Again { first, times: 2 } }] if (at - 1.413).abs() < 0.003 && (first - 0.31).abs() < 0.003), "{all:?}");
    }

    #[test]
    fn silence_and_a_steady_noise_tell_nothing_more() {
        assert!(played(&nothing(2.0), &nothing(2.0)).is_empty());
        let sound = noise(5.0, 0.1, 9);
        let all = played(&sound, &sound);
        assert!(matches!(all[..], [(Moment { what: What::Starts { .. }, .. }, _)]), "{all:?}");
    }
}
