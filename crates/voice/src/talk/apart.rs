//! Tells the person apart from Meccha's own voice while it speaks. What it
//! says is known sample by sample ([`OwnVoice`]); how it comes back from the
//! loudspeaker to the microphone is worked out while it speaks, ten times a
//! second, over the last second: how late, and through which room. What the
//! room makes of it is taken away, and what is left is held against it, band
//! by band. More left than there may be, in many bands for a twentieth of a
//! second, is somebody else.
//!
//! It may be wrong: then Meccha is silent for a moment, hears that nobody
//! speaks, and goes on. What counts as said is only what is written down
//! after that.

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::OnceLock;
use std::time::Instant;

use super::own_voice::OwnVoice;
use crate::features::RATE;

/// A hundredth of a second, the step.
const PART: usize = RATE / 100;
/// So much sound is looked at to know the room, and no more than the
/// transform holds together with the room.
const KEEP: usize = 14_400;
const ALL: usize = 16_384;
/// The room: so long goes on what is still taken away.
const ROOM: usize = 1024;
/// So late may the loudspeaker be, and the room begins so much before the
/// strongest that comes from it.
const LATEST: usize = RATE * 35 / 100;
const LEAD: usize = 80;
/// The room is worked out anew every so many parts.
const EVERY: usize = 10;
/// The peak of what is alike in both sounds stands so high above the rest.
const SURE: f32 = 15.0;
/// What was heard, for the words from before it was noticed.
const HELD: usize = RATE;
/// A window of the bands.
const WINDOW: usize = 512;
const BANDS: usize = 21;
/// Decibels above what may be left, on average over the bands, and for how
/// many parts one after the other.
const LIMIT: f32 = 6.0;
const ROW: usize = 5;
/// Below the limit, but above this, something of a word has begun.
const BEGUN: f32 = 2.0;
/// What may be left of its own voice until it has shown better.
const UNTRIED: f32 = 0.7;
/// Louder than this its own voice can be heard.
const LOUD: f32 = 1e-6;

// ── The transform ───────────────────────────────────────────────────────

struct Complex {
    re: Vec<f32>,
    im: Vec<f32>,
}

/// The turns of the longest transform.
fn turns() -> &'static (Vec<f32>, Vec<f32>) {
    static TURNS: OnceLock<(Vec<f32>, Vec<f32>)> = OnceLock::new();
    TURNS.get_or_init(|| {
        let angle = |i: usize| -2.0 * PI * i as f64 / ALL as f64;
        ((0..ALL / 2).map(|i| angle(i).cos() as f32).collect(), (0..ALL / 2).map(|i| angle(i).sin() as f32).collect())
    })
}

/// In place; the length is a power of two up to [`ALL`].
fn transform(re: &mut [f32], im: &mut [f32]) {
    let (cos, sin) = turns();
    let n = re.len();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - n.trailing_zeros());
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut half = 1;
    while half < n {
        let step = ALL / 2 / half;
        for start in (0..n).step_by(2 * half) {
            let (re_a, re_b) = re[start..start + 2 * half].split_at_mut(half);
            let (im_a, im_b) = im[start..start + 2 * half].split_at_mut(half);
            for j in 0..half {
                let (c, s) = (cos[j * step], sin[j * step]);
                let (r, i) = (re_b[j] * c - im_b[j] * s, re_b[j] * s + im_b[j] * c);
                (re_b[j], im_b[j]) = (re_a[j] - r, im_a[j] - i);
                re_a[j] += r;
                im_a[j] += i;
            }
        }
        half *= 2;
    }
}

/// Of `sound`, which begins at `from`, with silence around it.
fn spectrum(sound: &[f32], from: usize) -> Complex {
    let (mut re, mut im) = (vec![0.0; ALL], vec![0.0; ALL]);
    re[from..from + sound.len()].copy_from_slice(sound);
    transform(&mut re, &mut im);
    Complex { re, im }
}

/// The sound of a spectrum.
fn back(mut of: Complex) -> Vec<f32> {
    // The other way round is the same transform with both parts swapped.
    transform(&mut of.im, &mut of.re);
    of.re.iter_mut().for_each(|s| *s /= ALL as f32);
    of.re
}

/// `a` times `b`; or `a` mirrored in time, which finds it in `b`.
fn times(a: &Complex, b: &Complex, mirrored: bool) -> Complex {
    let sign = if mirrored { -1.0 } else { 1.0 };
    let (mut re, mut im) = (Vec::with_capacity(ALL), Vec::with_capacity(ALL));
    for n in 0..ALL {
        let (ar, ai, br, bi) = (a.re[n], a.im[n] * sign, b.re[n], b.im[n]);
        re.push(ar * br - ai * bi);
        im.push(ar * bi + ai * br);
    }
    Complex { re, im }
}

fn dot(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b).map(|(a, b)| f64::from(*a) * f64::from(*b)).sum()
}

fn power(sound: &[f32]) -> f32 {
    sound.iter().map(|s| s * s).sum::<f32>() / sound.len().max(1) as f32
}

// ── Bands ───────────────────────────────────────────────────────────────

type Bands = [f32; BANDS];

/// Hann's window, and the bins where each band begins, with the end.
fn shape() -> &'static (Vec<f32>, Vec<usize>) {
    static SHAPE: OnceLock<(Vec<f32>, Vec<usize>)> = OnceLock::new();
    SHAPE.get_or_init(|| {
        let window = (0..WINDOW).map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / (WINDOW - 1) as f64).cos()) as f32).collect();
        // Every 100 Hz up to 900, and from 1 to 6.5 kHz ever wider.
        let edges = (2..10).map(|n| f64::from(n) * 100.0).chain((0..14).map(|n| 1000.0 * 6.5f64.powf(f64::from(n) / 13.0)));
        (window, edges.map(|hz| (hz * WINDOW as f64 / RATE as f64).ceil() as usize).collect())
    })
}

/// How much is in each band; of a shorter sound, with silence before it.
fn bands(sound: &[f32]) -> Bands {
    let (window, edges) = shape();
    let sound = &sound[sound.len().saturating_sub(WINDOW)..];
    let (mut re, mut im) = ([0.0f32; WINDOW], [0.0f32; WINDOW]);
    let from = WINDOW - sound.len();
    for (n, s) in sound.iter().enumerate() {
        re[from + n] = s * window[from + n];
    }
    transform(&mut re, &mut im);
    std::array::from_fn(|band| (edges[band]..edges[band + 1]).map(|bin| re[bin] * re[bin] + im[bin] * im[bin]).sum::<f32>() / (WINDOW * WINDOW) as f32 / 0.14)
}

// ── The room ────────────────────────────────────────────────────────────

/// What becomes of its own voice on the way to the microphone.
#[derive(Clone, Default)]
struct Room {
    /// So many samples later it begins.
    late: usize,
    shape: Vec<f32>,
    /// What it makes of what was said in the last second; and what goes on in
    /// each band after that has ended, soon and long.
    own: Vec<f32>,
    soon: Bands,
    long: Bands,
}

impl Room {
    fn others(&self, heard: &[f32], from: usize) -> Vec<f32> {
        heard[from..].iter().zip(&self.own[from..]).map(|(h, o)| h - o).collect()
    }

    /// The newest part of its own voice that is heard now.
    fn hears(&mut self, next: i64, voice: &OwnVoice) {
        let from = next - (PART + self.late) as i64;
        let said = voice.said(from - (ROOM - 1) as i64, from + PART as i64);
        self.own.extend((0..PART).map(|n| said[n..n + ROOM].iter().rev().zip(&self.shape).map(|(s, r)| s * r).sum::<f32>()));
    }

    /// Decibels above what there may be, on average over the bands.
    fn measure(&mut self, heard: &[f32], stays: &Bands, rest: &Bands) -> f32 {
        let from = heard.len().saturating_sub(WINDOW);
        let (left, own) = (bands(&self.others(heard, from)), bands(&self.own[from..]));
        let mut sum = 0.0;
        for band in 0..BANDS {
            self.soon[band] = (self.soon[band] * 0.75).max(own[band]);
            self.long[band] = (self.long[band] * 0.89).max(own[band] * 0.03);
            let may = self.soon[band] * stays[band] * 2.0 + self.long[band] + rest[band] * 4.0 + 1e-10;
            sum += (10.0 * (left[band] / may).max(1e-9).log10()).clamp(0.0, 12.0);
        }
        sum / BANDS as f32
    }
}

/// How many samples `heard` comes after `own`, and how clearly.
fn lateness(own: &[f32], heard: &[f32]) -> (usize, f32) {
    let mut both = times(&spectrum(own, 0), &spectrum(heard, 0), true);
    for n in 0..ALL {
        let hz = n.min(ALL - n) * RATE / ALL;
        let much = (both.re[n].powi(2) + both.im[n].powi(2)).sqrt();
        // Loud vowels would hide where it is; what is in every band shows it.
        let scale = if (200..6000).contains(&hz) && much > 0.0 { much.powf(-0.7) } else { 0.0 };
        both.re[n] *= scale;
        both.im[n] *= scale;
    }
    let alike = &back(both)[..LATEST];
    let late = (0..LATEST).max_by(|a, b| alike[*a].abs().total_cmp(&alike[*b].abs())).unwrap_or(0);
    (late, alike[late].abs() / (power(alike).sqrt() + f32::MIN_POSITIVE))
}

/// `own` through the room. It begins [`ROOM`] − 1 samples before `heard`.
fn through(own: &Complex, room: &[f32], len: usize) -> Vec<f32> {
    back(times(own, &spectrum(room, 0), false))[ROOM - 1..ROOM - 1 + len].to_vec()
}

/// The room that makes `heard` out of `own`, best where `weight` is high,
/// beginning with the one that is known: least squares, step by step.
fn fit(own: &Complex, heard: &[f32], mut room: Vec<f32>, weight: &[f32], steps: usize, all: f64) -> Vec<f32> {
    let weighed = |sound: Vec<f32>| sound.iter().zip(weight).map(|(s, w)| s * w).collect::<Vec<f32>>();
    let found = |sound: Vec<f32>| back(times(own, &spectrum(&weighed(sound), ROOM - 1), true))[..ROOM].to_vec();
    // Holds back what the sound says nothing of.
    let holds = (1e-3 * all + 1e-12) as f32;
    let left = heard.iter().zip(through(own, &room, heard.len())).map(|(h, m)| h - m).collect();
    let mut rest: Vec<f32> = found(left).iter().zip(&room).map(|(r, k)| r - holds * k).collect();
    let mut way = rest.clone();
    let mut size = dot(&rest, &rest);
    for _ in 0..steps {
        let turned: Vec<f32> = found(through(own, &way, heard.len())).iter().zip(&way).map(|(t, w)| t + holds * w).collect();
        let far = size / dot(&way, &turned);
        if !far.is_finite() {
            break;
        }
        room.iter_mut().zip(&way).for_each(|(r, w)| *r += far as f32 * w);
        rest.iter_mut().zip(&turned).for_each(|(r, t)| *r -= far as f32 * t);
        let before = std::mem::replace(&mut size, dot(&rest, &rest));
        let turn = (size / before) as f32;
        way.iter_mut().zip(&rest).for_each(|(w, r)| *w = r + turn * *w);
    }
    room
}

// ── Side by side ────────────────────────────────────────────────────────

/// What the microphone hears beside its own voice, for one conversation.
pub(crate) struct Apart {
    /// Not a whole part yet.
    waits: Vec<f32>,
    /// By the clock of its own voice: the sample after the last whole part.
    next: Option<i64>,
    /// How far `next` was from where the clock wants it, at most, in the last
    /// so many samples: sound comes late or in time, never early.
    off: (usize, i64),
    /// What was heard, the last second.
    heard: Vec<f32>,
    /// The room as it is known now, and as it was before that: one second in
    /// between can say too little of it. Somebody is only who is neither.
    rooms: Vec<Room>,
    /// It speaks where the microphone does not hear it: a headset.
    apart: bool,
    /// What stays of its own voice, by band, and what is there when nobody
    /// speaks.
    stays: Bands,
    rest: Option<Bands>,
    calm: Bands,
    /// Parts in which its voice sounded since it began to speak.
    sounded: usize,
    /// And how long it has been silent.
    silent: usize,
    parts: usize,
    /// The room was not known when it began to speak.
    fresh: bool,
    /// How much is left in each part of the last second; none where that is
    /// not known yet.
    left: VecDeque<Option<f32>>,
}

impl Apart {
    pub fn new() -> Apart {
        Apart { waits: Vec::new(), next: None, off: (0, i64::MIN), heard: Vec::new(), rooms: Vec::new(), apart: false, stays: [UNTRIED; BANDS], rest: None, calm: [0.0; BANDS], sounded: 0, silent: usize::MAX / 2, parts: 0, fresh: true, left: VecDeque::new() }
    }

    /// Another microphone: another room.
    pub fn moved(&mut self) {
        *self = Apart::new();
    }

    /// It knows what its own voice sounds like here.
    pub fn is_ready(&self) -> bool {
        !self.rooms.is_empty() || self.apart
    }

    /// New sound came. What is not its own of all that is a whole part now.
    pub fn hear(&mut self, new: &[f32], voice: &OwnVoice) -> Vec<f32> {
        self.hear_at(voice.at(Instant::now()), new, voice)
    }

    fn hear_at(&mut self, now: i64, new: &[f32], voice: &OwnVoice) -> Vec<f32> {
        self.waits.extend_from_slice(new);
        if !new.is_empty() {
            self.keeps_step(now, new.len());
        }
        let whole = self.waits.len() - self.waits.len() % PART;
        let sound: Vec<f32> = self.waits.drain(..whole).collect();
        sound.chunks_exact(PART).for_each(|part| self.part(part, voice));
        let from = self.heard.len() - whole.min(self.heard.len());
        self.others(from)
    }

    fn others(&self, from: usize) -> Vec<f32> {
        self.rooms.first().map_or_else(|| self.heard[from..].to_vec(), |room| room.others(&self.heard, from))
    }

    /// Holds both sounds together by the clock. How late the loudspeaker is
    /// comes on top and is worked out; it only must not jump.
    fn keeps_step(&mut self, now: i64, new: usize) {
        let wanted = now - self.waits.len() as i64;
        let next = *self.next.get_or_insert(wanted);
        let off = next - wanted;
        self.off = (self.off.0 + new, self.off.1.max(off));
        if off.unsigned_abs() as usize > RATE / 4 {
            // The machine stood still.
            (self.next, self.off) = (Some(wanted), (0, i64::MIN));
        } else if self.off.0 >= 2 * RATE {
            if self.off.1.unsigned_abs() as usize > 2 * PART {
                self.next = Some(next - self.off.1);
            }
            self.off = (0, i64::MIN);
        }
    }

    fn part(&mut self, part: &[f32], voice: &OwnVoice) {
        let Some(next) = self.next.as_mut() else { return };
        *next += PART as i64;
        let next = *next;
        self.parts += 1;
        let sounds = power(&voice.said(next - PART as i64, next)) > LOUD;
        self.sounded += usize::from(sounds);
        self.silent = if sounds { 0 } else { self.silent.saturating_add(1) };
        self.heard.extend_from_slice(part);
        // Longer than the way through the room, and nothing of it is there.
        if self.silent > 100 {
            (self.sounded, self.fresh, self.stays) = (0, !self.is_ready(), [UNTRIED; BANDS]);
            for room in &mut self.rooms {
                room.own.resize(self.heard.len(), 0.0);
                (room.soon, room.long) = ([0.0; BANDS], [0.0; BANDS]);
            }
            self.rests();
            self.notes(Some(0.0));
            return;
        }
        if self.sounded >= 20 && self.parts.is_multiple_of(EVERY) {
            self.learns(next, voice);
        }
        let rest = self.rest.unwrap_or([2.5e-8; BANDS]);
        for room in &mut self.rooms {
            room.hears(next, voice);
        }
        let measured = self.rooms.iter_mut().map(|room| room.measure(&self.heard, &self.stays, &rest)).reduce(f32::min);
        // With a headset nothing of it is there.
        let left = measured.or_else(|| self.apart.then(|| Room { own: vec![0.0; self.heard.len()], ..Room::default() }.measure(&self.heard, &self.stays, &rest)));
        self.notes(left);
    }

    fn notes(&mut self, left: Option<f32>) {
        let old = self.heard.len().saturating_sub(HELD);
        self.heard.drain(..old);
        for room in &mut self.rooms {
            room.own.drain(..old);
        }
        self.left.push_back(left);
        if self.left.len() > HELD / PART {
            self.left.pop_front();
        }
    }

    /// What the room is like while nobody speaks: the quietest of late.
    fn rests(&mut self) {
        let now = bands(&self.heard);
        self.calm.iter_mut().zip(&now).for_each(|(calm, now)| *calm += 0.1 * (now - *calm));
        let calm = self.calm;
        match &mut self.rest {
            Some(rest) => rest.iter_mut().zip(&calm).for_each(|(rest, calm)| *rest = calm.min(*rest * 1.002 + 1e-13)),
            // Not before it has settled.
            None if self.parts > 40 => self.rest = Some(calm),
            None => {}
        }
    }

    /// Works the room out from the last second.
    fn learns(&mut self, next: i64, voice: &OwnVoice) {
        // `heard` holds the newest part already, the rooms' own do not.
        let len = self.heard.len().min(KEEP);
        let heard = &self.heard[self.heard.len() - len..];
        let first = next - len as i64;
        let own = voice.said(first, next);
        let all = power(&own);
        if len < 2000 || all <= LOUD {
            return;
        }
        let (late, sure) = lateness(&own, heard);
        if sure < SURE {
            self.apart |= self.rooms.is_empty() && self.sounded >= 60 && self.is_calm();
            return;
        }
        self.apart = false;
        let late = late.saturating_sub(LEAD);
        self.rooms.truncate(1);
        let before = self.rooms.pop();
        let (late, shape, steps) = match &before {
            Some(room) => (if room.late.abs_diff(late) <= 8 { room.late } else { late }, room.shape.clone(), 5),
            None => (late, vec![0.0; ROOM], 12),
        };
        let from = first - late as i64;
        let own = spectrum(&voice.said(from - (ROOM - 1) as i64, from + len as i64), 0);
        // What does not fit counts less: the person is not its echo.
        let made = through(&own, &shape, len);
        let odd: Vec<f32> = heard.chunks(PART).zip(made.chunks(PART)).map(|(h, m)| h.iter().zip(m).map(|(h, m)| (h - m).powi(2)).sum::<f32>() / h.len() as f32).collect();
        let usual = median(odd.clone()) * 0.3 + LOUD;
        let most = odd.iter().map(|o| 1.0 / (o + usual)).fold(0.0, f32::max);
        let weight: Vec<f32> = (0..len).map(|n| 1.0 / (odd[n / PART] + usual) / most).collect();
        let shape = fit(&own, heard, shape, &weight, steps, f64::from(all) * weight.iter().map(|w| f64::from(*w)).sum::<f64>());
        // How much stays of it, by band: the usual, not what the person adds.
        let made = through(&own, &shape, len);
        let left: Vec<f32> = heard.iter().zip(&made).map(|(h, m)| h - m).collect();
        let seen: Vec<(Bands, Bands)> = (WINDOW..=len).step_by(2 * PART).map(|end| (bands(&made[..end]), bands(&left[..end]))).collect();
        // What it has shown in the first moments counts little.
        let trust = ((self.sounded as f32 - 20.0) / 60.0).clamp(0.0, 1.0);
        for band in 0..BANDS {
            let loudest = seen.iter().map(|s| s.0[band]).fold(0.0, f32::max);
            let shares: Vec<f32> = seen.iter().filter(|s| s.0[band] > loudest * 0.03).map(|s| s.1[band] / s.0[band]).collect();
            if shares.len() > 3 {
                let share = median(shares).clamp(0.003, UNTRIED);
                self.stays[band] = share.powf(trust) * UNTRIED.powf(1.0 - trust);
            }
        }
        // And what the last moments were with the room as it is known now.
        let mut room = before.clone().unwrap_or_else(|| Room { own: vec![0.0; self.heard.len() - PART], ..Room::default() });
        let known = room.own.len();
        room.own[known + PART - len..].copy_from_slice(&made[..len - PART]);
        (room.late, room.shape) = (late, shape);
        self.rooms.push(room);
        self.rooms.extend(before);
    }

    /// It speaks, and the microphone hears no more than when it does not.
    fn is_calm(&self) -> bool {
        let Some(rest) = self.rest else { return false };
        let loud = |end: usize| bands(&self.heard[..end]).iter().zip(&rest).filter(|(now, rest)| **now > *rest * 8.0 + 1e-10).count() > BANDS / 3;
        let all: Vec<bool> = (WINDOW..=self.heard.len()).step_by(4 * PART).map(loud).collect();
        all.iter().filter(|l| **l).count() * 10 < all.len()
    }

    /// Whether somebody speaks beside it. `doubts`: so often they did not.
    pub fn is_somebody(&self, doubts: u32) -> bool {
        let limit = LIMIT + doubts as f32 + if self.fresh && self.sounded < 100 { 1.0 } else { 0.0 };
        self.left.len() >= ROW && self.left.iter().rev().take(ROW).all(|left| left.is_some_and(|left| left > limit))
    }

    /// What was heard since they began, as well as that can be known, without
    /// its own voice.
    pub fn since_they_began(&self) -> Vec<f32> {
        // Back over every pause that is shorter than between two words.
        let (mut parts, mut pause) = (0, 0);
        for (n, left) in self.left.iter().rev().enumerate() {
            pause = if left.is_none_or(|left| left > BEGUN) { 0 } else { pause + 1 };
            if pause > 15 {
                break;
            }
            parts = n + 1 - pause;
        }
        // And the soft beginning of a word.
        let samples = (parts + 10) * PART;
        self.others(self.heard.len().saturating_sub(samples))
    }
}

fn median(mut all: Vec<f32>) -> f32 {
    let middle = all.len() / 2;
    if all.is_empty() {
        return 0.0;
    }
    *all.select_nth_unstable_by(middle, f32::total_cmp).1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::Resampler;

    /// The same numbers every time, from -1 to 1.
    struct Dice(u64);

    impl Dice {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 40) as f32 / (1u64 << 23) as f32 - 1.0
        }
    }

    /// Something like speech: a throat with a changing pitch, through three
    /// resonances that change with each syllable, a hiss before some of them,
    /// and pauses. About -20 dB.
    fn speech(seed: u64, pitch: f32, seconds: usize) -> Vec<f32> {
        let mut dice = Dice(seed);
        let mut sound = Vec::with_capacity(seconds * RATE);
        let mut phase = 0.0f32;
        while sound.len() < seconds * RATE {
            let len = RATE * (160 + ((dice.next() + 1.0) * 30.0) as usize) / 1000;
            let hiss = if dice.next() > 0.0 { len / 4 } else { 0 };
            let rests = if dice.next() > 0.6 { RATE / 5 } else { RATE / 40 };
            let tone = pitch * (1.0 + 0.2 * dice.next());
            let at = [500.0 + 250.0 * dice.next(), 1500.0 + 600.0 * dice.next(), 3000.0 + 700.0 * dice.next()];
            let mut held = [[0.0f32; 2]; 3];
            for n in 0..len {
                let swell = (std::f32::consts::PI * n as f32 / len as f32).sin();
                phase += tone * (1.0 + 0.1 * n as f32 / len as f32) / RATE as f32;
                let beat = if phase >= 1.0 { 1.0 } else { 0.0 };
                phase = phase.fract();
                let source = if n < hiss { 0.3 * dice.next() } else { beat + 0.01 * dice.next() };
                let mut out = 0.0;
                for (hz, held) in at.iter().zip(&mut held) {
                    let wide = (-std::f32::consts::PI * 100.0 / RATE as f32).exp();
                    let now = source + 2.0 * wide * (2.0 * std::f32::consts::PI * hz / RATE as f32).cos() * held[0] - wide * wide * held[1];
                    *held = [now, held[0]];
                    out += now * (1.0 - wide) * 3.0;
                }
                sound.push(out * swell);
            }
            sound.extend(std::iter::repeat_n(0.0, rests));
        }
        sound.truncate(seconds * RATE);
        let loud = 0.1 / power(&sound).sqrt();
        sound.iter().map(|s| (s * loud).clamp(-1.0, 1.0)).collect()
    }

    /// A loudspeaker, a room and a microphone.
    #[derive(Clone, Copy, Debug)]
    struct Hall {
        /// Milliseconds until it comes back, and until it has faded.
        late: usize,
        fades: usize,
        /// How loud, and how much the loudspeaker bends it.
        loud: f32,
        bends: f32,
        /// The microphone's clock runs so much faster.
        drifts: f64,
    }

    impl Hall {
        fn hears(self, own: &[f32]) -> Vec<f32> {
            let mut dice = Dice(self.late as u64 + 7);
            let mut way = vec![0.0f32; RATE * self.fades / 1000 / 2];
            for (n, tap) in way.iter_mut().enumerate() {
                *tap = 0.06 * dice.next() * 10f32.powf(-3.0 * n as f32 / (RATE * self.fades / 1000) as f32);
            }
            way[0] = 1.0;
            let bent: Vec<f32> = own.iter().map(|s| s - self.bends * s * s * s * 10.0).collect();
            let late = self.late * RATE / 1000;
            let mut heard = vec![0.0; late];
            heard.extend((0..bent.len()).map(|n| way.iter().zip(bent[..=n].iter().rev()).map(|(w, s)| w * s).sum::<f32>()));
            let much = self.loud * 0.1 / power(&heard).sqrt();
            let at = |n: usize| {
                let place = n as f64 * (1.0 + self.drifts);
                let (whole, part) = (place as usize, place.fract() as f32);
                let of = |n: usize| heard.get(n).copied().unwrap_or(0.0);
                (of(whole) * (1.0 - part) + of(whole + 1) * part) * much
            };
            (0..own.len()).map(at).collect()
        }
    }

    const HALLS: [Hall; 5] = [
        Hall { late: 20, fades: 150, loud: 1.0, bends: 0.0, drifts: 0.0 },
        Hall { late: 45, fades: 300, loud: 1.0, bends: 0.2, drifts: 0.0 },
        Hall { late: 120, fades: 400, loud: 0.5, bends: 0.1, drifts: 50e-6 },
        Hall { late: 200, fades: 250, loud: 1.0, bends: 0.1, drifts: -100e-6 },
        // A headset: next to nothing comes back.
        Hall { late: 30, fades: 100, loud: 0.0001, bends: 0.0, drifts: 0.0 },
    ];

    type Detector<'a> = &'a mut dyn FnMut(&[f32]) -> f32;

    /// Meccha says `own` after a second of silence, and somebody else says
    /// `person`. When somebody was noticed, each a doubt as if nobody had been
    /// there, and what was heard of them the first time.
    fn stands(hall: Hall, own: &[f32], person: &[f32], mut detector: Option<Detector>) -> (Vec<usize>, Vec<f32>) {
        let (voice, mut apart, mut dice) = (OwnVoice::default(), Apart::new(), Dice(3));
        let mut said = vec![0.0; RATE];
        said.extend_from_slice(own);
        let room = hall.hears(&said);
        let (mut noticed, mut heard) = (Vec::new(), Vec::new());
        // As the engine does it: only what the detector takes for speech.
        let (mut frames, mut spoke) = (Vec::new(), None);
        // The loudspeaker is given a tenth of a second ahead.
        let mut given = RATE;
        for end in (PART..=said.len()).step_by(PART) {
            while end >= RATE && given < (end + RATE / 10).min(said.len()) {
                let next = (given + 2 * PART).min(said.len());
                voice.says_at(end as i64, RATE as u32, &said[given..next]);
                given = next;
            }
            let sound: Vec<f32> = (end - PART..end).map(|n| room[n] + person.get(n).unwrap_or(&0.0) + 0.0002 * dice.next()).collect();
            let shaken = ((dice.next() + 1.0) * 70.0) as i64;
            let clean = apart.hear_at(end as i64 + shaken, &sound, &voice);
            if let Some(detector) = &mut detector {
                frames.extend(clean);
                while frames.len() >= crate::vad::FRAME {
                    let frame: Vec<f32> = frames.drain(..crate::vad::FRAME).collect();
                    if detector(&frame) > crate::live::SPEECH {
                        spoke = Some(end);
                    }
                }
            }
            let speech = detector.is_none() || spoke.is_some_and(|at| end - at < RATE / 4);
            if noticed.last().is_none_or(|last| end - last > 2 * RATE) && speech && apart.is_somebody(voice.doubts()) {
                voice.doubt();
                noticed.push(end);
                if heard.is_empty() {
                    heard = apart.since_they_began();
                }
            }
        }
        (noticed, heard)
    }

    /// Somebody types: a click and a duller one, five times a second.
    fn keys(seconds: usize) -> Vec<f32> {
        let (mut dice, mut sound) = (Dice(21), vec![0.0; seconds * RATE]);
        let mut at = RATE;
        while at + RATE / 5 < sound.len() {
            let strong = 0.25 + 0.1 * dice.next();
            for (from, much, ms) in [(at, strong, 3.0), (at + RATE / 14, strong * 0.5, 6.0)] {
                for n in 0..RATE / 25 {
                    sound[from + n] += much * dice.next() * (-(n as f32) * 1000.0 / RATE as f32 / ms).exp();
                }
            }
            at += RATE / 6 + ((dice.next() + 1.0) * RATE as f32 / 30.0) as usize;
        }
        sound
    }

    /// A cough, twice: a burst of noise that dies away.
    fn cough() -> Vec<f32> {
        let (mut dice, mut sound) = (Dice(33), Vec::new());
        for _ in 0..2 {
            let mut low = 0.0;
            for n in 0..RATE / 3 {
                low += 0.35 * (dice.next() - low);
                let time = n as f32 / RATE as f32;
                sound.push(0.9 * low * (time * 100.0).min(1.0) * (-time * 12.0).exp());
            }
        }
        sound
    }

    #[test]
    fn its_own_voice_is_nobody_else() {
        for (n, hall) in HALLS.into_iter().enumerate() {
            let (noticed, _) = stands(hall, &speech(n as u64 + 1, 190.0, 40), &[], None);
            assert!(noticed.is_empty(), "{hall:?}: at {:?}", noticed.iter().map(|at| *at as f32 / RATE as f32).collect::<Vec<_>>());
        }
    }

    #[test]
    fn somebody_who_speaks_over_it_is_noticed_and_understood() {
        let mut took = Vec::new();
        for (n, hall) in HALLS.into_iter().enumerate() {
            for (k, begins) in [1.3f32, 2.5, 4.1, 6.0].into_iter().enumerate() {
                let own = speech(n as u64 + 11, 190.0, 8);
                let words = speech((10 * n + k) as u64 + 50, 110.0, 2);
                let from = (begins * RATE as f32) as usize;
                let mut person = vec![0.0; from];
                person.extend_from_slice(&words);
                let (noticed, heard) = stands(hall, &own, &person, None);
                let at = *noticed.first().unwrap_or_else(|| panic!("nobody was noticed in {hall:?} at {begins} s"));
                assert!(at > from, "{hall:?}: {} before {begins}", at as f32 / RATE as f32);
                let late = (at - from) * 1000 / RATE;
                // What was theirs of what was heard since they began.
                let theirs: Vec<f32> = (at - heard.len()..at).map(|n| person[n]).collect();
                let odd: Vec<f32> = heard.iter().zip(&theirs).map(|(h, t)| h - t).collect();
                let clean = 10.0 * (power(&theirs) / power(&odd)).log10();
                println!("{hall:?}, after {begins} s: noticed after {late} ms, {clean:.0} dB over what is left");
                took.push(late);
            }
        }
        took.sort_unstable();
        println!("noticed after {} ms, at worst {} ms", took[took.len() / 2], took[took.len() - 1]);
        assert!(took[took.len() / 2] <= 200 && took[took.len() - 1] <= 700, "{took:?}");
    }

    /// The rooms of the trial, each with the loudspeaker as loud as the person
    /// and 10 dB louder, and a headset, with real voices and the real detector
    /// (`.github/workflows/talk.yml`): how often nobody is taken for somebody,
    /// how soon somebody is noticed, loud or quiet, and what else a room has:
    /// keys, a cough, and a second person, whom nothing tells from the first.
    #[test]
    fn a_whole_conversation_in_every_room() {
        let (Ok(answer), Ok(questions)) = (std::env::var("MECCHA_EARS_SPEECH"), std::env::var("MECCHA_TALK_SPEECH")) else { return println!("not run: no voices") };
        let read = |path: std::path::PathBuf| {
            let (rate, sound) = crate::talk::mouth::wave(&std::fs::read(path).unwrap()).unwrap();
            let sound = Resampler::new(rate).push(&sound);
            let loud = 0.1 / power(&sound).sqrt();
            let from = sound.iter().position(|s| s.abs() * loud > 0.02).unwrap();
            sound[from..].iter().map(|s| s * loud).collect::<Vec<f32>>()
        };
        let answer = read(answer.into());
        let mut questions: Vec<_> = std::fs::read_dir(questions).unwrap().map(|file| file.unwrap().path()).collect();
        questions.sort();
        let questions: Vec<Vec<f32>> = questions.into_iter().map(read).collect();
        let mut own = Vec::new();
        for _ in 0..4 {
            own.extend_from_slice(&answer);
            own.extend(vec![0.0; RATE * 5 / 2]);
        }
        let engine = crate::Voice::new();
        let stands = |hall: Hall, own: &[f32], person: &[f32]| {
            let Ok(crate::Scribe { mut detector, .. }) = engine.scribe(None) else { panic!("whole_way.rs has fetched the detector") };
            stands(hall, own, person, Some(&mut *detector)).0
        };
        let mut table = String::from(
            "| room | loudspeaker | nobody taken for somebody, at s | listens only when silent | somebody noticed after ms | not in 1.5 s | who is 12 dB quieter | not in 1.5 s | silent for keys, in 15 s | for a cough, of 3 | a second person noticed after ms |\n|---|---|---|---|---|---|---|---|---|---|---|\n",
        );
        let (mut wrong, mut gave_up, mut all) = (0, 0, Vec::new());
        let halls = HALLS[..4].iter().flat_map(|hall| [(*hall, 1.0), (*hall, 3.16)]).chain([(HALLS[4], HALLS[4].loud)]);
        for (hall, louder) in halls {
            let hall = Hall { loud: louder, ..hall };
            // Known by then, and somewhere in the middle of it.
            let from = |n: usize| RATE * (4 + n) + n * RATE / 7;
            let after = |n: usize, person: &[f32]| {
                let mut there = vec![0.0; from(n)];
                there.extend_from_slice(person);
                let noticed = stands(hall, &answer[..(from(n) + RATE).min(answer.len())], &there);
                noticed.into_iter().find(|at| *at > from(n) && *at < from(n) + RATE * 3 / 2).map(|at| (at - from(n)) * 1000 / RATE)
            };
            let often = |much: f32, count: usize| {
                let quiet = |words: &Vec<f32>| words.iter().map(|s| s * much).collect::<Vec<f32>>();
                let mut late: Vec<usize> = questions.iter().enumerate().take(count).filter_map(|(n, words)| after(n, &quiet(words))).collect();
                late.sort_unstable();
                (count - late.len(), late)
            };
            let noticed = stands(hall, &own, &[]);
            let given_up = noticed.len() >= 3;
            let ((missed, late), (quiet_missed, quiet)) = (often(1.0, 6), often(0.25, 6));
            let typed = stands(hall, &answer[..(15 * RATE).min(answer.len())], &keys(15)).len();
            let coughed = (0..3).filter(|n| after(*n, &cough()).is_some()).count();
            let second = after(2, &questions.concat().iter().map(|s| s * 0.4).collect::<Vec<f32>>());
            let at: Vec<String> = noticed.iter().map(|at| format!("{:.1}", *at as f32 / RATE as f32 - 1.0)).collect();
            let row = format!(
                "| {} ms, fades in {} ms | {} | {} | {} | {late:?} | {missed} of 6 | {quiet:?} | {quiet_missed} of 6 | {typed} | {coughed} | {} |\n",
                hall.late, hall.fades, if louder > 1.0 { "10 dB louder" } else if louder < 0.1 { "a headset" } else { "as loud" }, at.join(" "), if given_up { "yes" } else { "no" }, second.map_or("no".into(), |ms| ms.to_string())
            );
            print!("{row}");
            table += &row;
            wrong += noticed.len();
            gave_up += usize::from(given_up);
            all.extend(late);
        }
        all.sort_unstable();
        table += &format!("\nNobody taken for somebody {wrong} times in 9 times {} s of its voice; given up in {gave_up} of 9. Somebody noticed after {} ms, at worst {} ms.\n", 4 * answer.len() / RATE, all[all.len() / 2], all[all.len() - 1]);
        println!("{table}");
        if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new().append(true).create(true).open(summary).unwrap();
            writeln!(file, "### Its own voice in every room, {}\n\n{table}", std::env::consts::OS).unwrap();
        }
        assert!(gave_up == 0, "{table}");
    }

    /// Ten times a second beside everything else.
    #[test]
    fn it_takes_little_time() {
        let own = speech(5, 190.0, 10);
        let began = Instant::now();
        let hall = Hall { fades: 20, ..HALLS[1] };
        stands(hall, &own, &[], None);
        println!("ten seconds took {:?}", began.elapsed());
        assert!(began.elapsed().as_secs_f32() < 5.0, "{:?}", began.elapsed());
    }
}
