//! Tells the person apart from Meccha's own voice while it speaks. What it
//! says is known sample by sample ([`OwnVoice`]); how it comes back from the
//! loudspeaker to the microphone is worked out while it speaks, ten times a
//! second, over the last second: how late, through which room, and how the
//! loudspeaker bends it. What the room makes of it is taken away, and what is
//! left is held against it, band by band. What is more than there may be adds
//! up over time, and enough of it is somebody else.
//!
//! At less than enough, Meccha's own voice becomes quieter for a moment. If
//! somebody speaks they stand out then; if nobody does, it comes back.
//!
//! It may be wrong: then Meccha is silent for a moment, hears that nobody
//! speaks, and goes on. What counts as said is only what is written down
//! after that.

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Instant;

use super::bends::{ways, Bend, RUN, WAYS};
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
/// Below this so many times, one after the other, and nothing of it is there:
/// a headset, whoever speaks meanwhile.
const NOTHING: f32 = 6.0;
const LOOKED: usize = 4;
/// What was heard, for the words from before it was noticed.
const HELD: usize = RATE;
/// A window of the bands.
const WINDOW: usize = 512;
const BANDS: usize = 21;
/// So many bands count, those in which most is left over: a voice is in a few
/// at a time.
const MOST: usize = 4;
/// What is left over in a band counts up to here, in decibels.
const CLEAR: f32 = 20.0;
/// Decibels over what may be left, in hundredths of a second: so much beyond
/// what is usual is somebody.
const USUAL: f32 = 8.0;
const SOMEBODY: f32 = 90.0;
/// And so much while its own voice is quiet.
const SOMEBODY_QUIET: f32 = 40.0;
/// So much of its voice has to be heard in a room that is new before anything
/// that is left of it can be somebody.
const NEW: usize = 120;
/// So much beyond a little less, and its own voice becomes quieter. When that
/// was for nothing twice in so many parts, and with each time more, it takes
/// twice as much: a loudspeaker that is turned up too far is not somebody.
const HINT: f32 = 6.0;
const PERHAPS: f32 = 30.0;
const VAIN: usize = 12_000;
/// Quieter for so many parts at least and at most, and until nothing has been
/// left over for so many.
const LOOKS: usize = 30;
const LOOKS_MOST: usize = 100;
const CALM: usize = 10;
/// Above this something of a word has begun.
const BEGUN: f32 = 6.0;
/// What may be left of its own voice until it has shown better, and the least
/// that is ever counted on, in decibels: soon after it, and in the time in
/// which the room fades.
const UNTRIED: f32 = -2.0;
const LEAST: f32 = -20.0;
const LEAST_LATER: f32 = -6.0;
const MOST_LATER: f32 = 6.0;
/// Louder than this its own voice can be heard.
const LOUD: f32 = 1e-7;
/// A sound is made as loud at every pitch from so many samples before it.
const ORDER: usize = 16;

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
fn back(of: Complex) -> Vec<f32> {
    both(of).re
}

/// The two sounds of a spectrum that was made of two.
fn both(mut of: Complex) -> Complex {
    // The other way round is the same transform with both parts swapped.
    transform(&mut of.im, &mut of.re);
    of.re.iter_mut().chain(&mut of.im).for_each(|s| *s /= ALL as f32);
    of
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

fn times_as_much(decibels: f32) -> f32 {
    10f32.powf(decibels / 10.0)
}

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

/// What was measured of one part.
#[derive(Clone, Copy)]
struct Measured {
    /// Decibels over what may be left, where that is most.
    over: f32,
    left: Bands,
    may: Bands,
}

impl Room {
    fn others(&self, heard: &[f32], from: usize) -> Vec<f32> {
        heard[from..].iter().zip(&self.own[from..]).map(|(h, o)| h - o).collect()
    }

    /// The newest part of its own voice that is heard now.
    fn hears(&mut self, next: i64, voice: &OwnVoice, bend: &Bend) {
        let from = next - (PART + self.late) as i64;
        let said = bend.bends(&voice.said(from - (ROOM - 1 + RUN) as i64, from + PART as i64));
        self.own.extend((0..PART).map(|n| said[n..n + ROOM].iter().rev().zip(&self.shape).map(|(s, r)| s * r).sum::<f32>()));
    }

    fn measure(&mut self, heard: &[f32], levels: &Levels, floor: &Bands) -> Measured {
        let from = heard.len().saturating_sub(WINDOW);
        let (left, own) = (bands(&self.others(heard, from)), bands(&self.own[from..]));
        let (mut may, mut over) = ([0.0; BANDS], [0.0; BANDS]);
        for band in 0..BANDS {
            self.soon[band] = (self.soon[band] * 0.75).max(own[band]);
            self.long[band] = (self.long[band] * 0.75).max(own[band] * 0.03);
            may[band] = self.soon[band] * times_as_much(levels.soon[band]) + self.long[band] * times_as_much(levels.later[band]) + floor[band];
            over[band] = (10.0 * (left[band] / may[band]).max(1e-9).log10()).clamp(0.0, CLEAR);
        }
        over.sort_unstable_by(f32::total_cmp);
        Measured { over: over[BANDS - MOST..].iter().sum::<f32>() / MOST as f32, left, may }
    }
}

/// How much stays of its own voice when what the room makes of it is taken
/// away, in decibels by band: learned from sound the room was not worked out
/// from. Nine parts in ten have less.
#[derive(Clone, PartialEq, Debug)]
struct Levels {
    soon: Bands,
    later: Bands,
    /// In so many parts it was seen.
    seen: Bands,
    seen_later: Bands,
}

impl Default for Levels {
    fn default() -> Levels {
        Levels { soon: [UNTRIED; BANDS], later: [0.0; BANDS], seen: [0.0; BANDS], seen_later: [0.0; BANDS] }
    }
}

impl Levels {
    fn learn(&mut self, room: &Room, now: &Measured, floor: &Bands, loudest: &mut Bands) {
        let step = |level: &mut f32, seen: &mut f32, more: bool, least: f32, most: f32| {
            *seen += 1.0;
            // Fast in the beginning, then steady.
            let step = 3.0 * (3.0 / seen.powf(0.7)).max(0.08);
            *level = (*level + if more { step * 0.9 } else { -step * 0.1 }).clamp(least, most);
        };
        for band in 0..BANDS {
            let (soon, long, more) = (room.soon[band], room.long[band], now.left[band] > now.may[band]);
            loudest[band] = (loudest[band] * 0.999).max(soon);
            if soon * times_as_much(self.soon[band]) > long * times_as_much(self.later[band]) {
                if soon > loudest[band] * 0.02 && soon > floor[band] * 3.0 {
                    step(&mut self.soon[band], &mut self.seen[band], more, LEAST, 0.0);
                }
            } else if long > floor[band] * 10.0 {
                step(&mut self.later[band], &mut self.seen_later[band], more, LEAST_LATER, MOST_LATER);
            }
        }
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
fn through(own: &Complex, room: &Complex, len: usize) -> Vec<f32> {
    back(times(own, room, false))[ROOM - 1..ROOM - 1 + len].to_vec()
}

/// What makes a sound like `own` equally strong at every pitch. Loud vowels
/// would else be all that the room is worked out for.
fn evens(own: &[f32]) -> [f32; ORDER + 1] {
    let mut alike: [f64; ORDER + 1] = std::array::from_fn(|by| dot(&own[by.min(own.len())..], own));
    alike[0] = alike[0] * 1.0003 + 1e-9;
    let mut by = [0.0; ORDER + 1];
    by[0] = 1.0;
    let mut left = alike[0];
    for n in 1..=ORDER {
        let turn = -(0..n).map(|k| by[k] * alike[n - k]).sum::<f64>() / left;
        let before = by;
        (1..=n).for_each(|k| by[k] = before[k] + turn * before[n - k]);
        left *= 1.0 - turn * turn;
    }
    by.map(|b| b as f32)
}

fn even(by: &[f32; ORDER + 1], sound: &[f32]) -> Vec<f32> {
    (0..sound.len()).map(|n| by.iter().zip(sound[..=n].iter().rev()).map(|(b, s)| b * s).sum()).collect()
}

/// The room that makes `heard` out of `own`, best where `weight` is high,
/// beginning with the one that is known: least squares, step by step. `holds`
/// keeps it as it was where the sound says nothing of it.
fn fit(own: &Complex, heard: &[f32], mut room: Vec<f32>, weight: &[f32], steps: usize, holds: f32) -> Vec<f32> {
    let weighed = |sound: Vec<f32>| sound.iter().zip(weight).map(|(s, w)| s * w).collect::<Vec<f32>>();
    let found = |sound: Vec<f32>| back(times(own, &spectrum(&weighed(sound), ROOM - 1), true))[..ROOM].to_vec();
    let made = |room: &[f32]| through(own, &spectrum(room, 0), heard.len());
    let mut rest = found(heard.iter().zip(made(&room)).map(|(h, m)| h - m).collect());
    let mut way = rest.clone();
    let mut size = dot(&rest, &rest);
    for _ in 0..steps {
        let turned: Vec<f32> = found(made(&way)).iter().zip(&way).map(|(t, w)| t + holds * w).collect();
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

/// Where the room begins to answer: its strongest sample.
fn strongest(room: &[f32]) -> usize {
    (0..room.len()).max_by(|a, b| room[*a].abs().total_cmp(&room[*b].abs())).unwrap_or(0)
}

// ── Side by side ────────────────────────────────────────────────────────

/// What was learned of a room, a microphone and a loudspeaker: the first guess
/// for the next conversation with the same microphone.
#[derive(Clone, PartialEq, Debug)]
struct Known {
    late: usize,
    shape: Vec<f32>,
    levels: Levels,
    bend: Bend,
}

impl Known {
    /// So many numbers: the lateness, the room, the levels, the bend.
    const NUMBERS: usize = 1 + ROOM + 2 * BANDS + WAYS + WAYS * WAYS + WAYS;

    /// The microphone's name in a line, then numbers.
    fn write(&self, microphone: &str) -> Vec<u8> {
        let mut all = format!("{}\n", microphone.replace('\n', " ")).into_bytes();
        let numbers = [self.late as f32].into_iter().chain(self.shape.iter().copied()).chain(self.levels.soon).chain(self.levels.later).chain(self.bend.numbers());
        all.extend(numbers.flat_map(f32::to_le_bytes));
        all
    }

    fn read(all: &[u8], microphone: &str) -> Option<Known> {
        let end = all.iter().position(|byte| *byte == b'\n')?;
        let numbers: Vec<f32> = all[end + 1..].chunks_exact(4).map(|four| f32::from_le_bytes([four[0], four[1], four[2], four[3]])).collect();
        if all[..end] != *microphone.replace('\n', " ").as_bytes() || numbers.len() != Known::NUMBERS || !numbers.iter().all(|n| n.is_finite()) {
            return None;
        }
        let (late, rest) = (numbers[0] as usize, &numbers[1..]);
        let (shape, rest) = rest.split_at(ROOM);
        let of = |from: usize| std::array::from_fn(|band| rest[from + band]);
        // It was seen often enough to be sure, and is held against what comes.
        let levels = Levels { soon: of(0), later: of(BANDS), seen: [200.0; BANDS], seen_later: [200.0; BANDS] };
        (late < LATEST).then(|| Known { late, shape: shape.to_vec(), levels, bend: Bend::of(&rest[2 * BANDS..]) })
    }
}

/// What the microphone hears beside its own voice, for one conversation.
pub(crate) struct Apart {
    /// The microphone, and the file where what is known of the room stays.
    microphone: String,
    file: Option<PathBuf>,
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
    /// The room fits what is heard now: one from an earlier conversation has
    /// to show that first.
    fits: bool,
    levels: Levels,
    loudest: Bands,
    bend: Bend,
    /// It speaks where the microphone does not hear it: a headset. And how
    /// often nothing of it was found.
    apart: bool,
    nothing: usize,
    /// What is there when nobody speaks.
    rest: Option<Bands>,
    calm: Bands,
    /// Parts in which its voice sounded since it began to speak, and with this
    /// room in all.
    sounded: usize,
    told: usize,
    /// And how long it has been silent.
    silent: usize,
    parts: usize,
    /// How much is left over in each part of the last second; none where that
    /// is not known yet.
    left: VecDeque<Option<f32>>,
    /// What was more than usual, added up: enough for a second look, enough to
    /// be sure, and that while its own voice is quiet.
    hint: f32,
    sure: f32,
    sure_quiet: f32,
    /// Somebody may be noticed now: nothing else is played, and it is not
    /// wrong too often here.
    pub heeds: bool,
    /// Its own voice is quieter since this part, and for so many nothing was
    /// left over.
    quieter: Option<(usize, usize)>,
    /// When that was for nothing.
    vain: VecDeque<usize>,
}

impl Apart {
    /// `file`: where what is known of the room is kept.
    pub fn new(microphone: &str, file: Option<PathBuf>) -> Apart {
        let mut apart = Apart {
            microphone: microphone.to_string(),
            waits: Vec::new(),
            next: None,
            off: (0, i64::MIN),
            heard: Vec::new(),
            rooms: Vec::new(),
            fits: false,
            levels: Levels::default(),
            loudest: [1e-7; BANDS],
            bend: Bend::default(),
            apart: false,
            nothing: 0,
            rest: None,
            calm: [0.0; BANDS],
            sounded: 0,
            told: 0,
            silent: usize::MAX / 2,
            parts: 0,
            left: VecDeque::new(),
            hint: 0.0,
            sure: 0.0,
            sure_quiet: 0.0,
            heeds: true,
            quieter: None,
            vain: VecDeque::new(),
            file,
        };
        let known = apart.file.as_ref().and_then(|file| std::fs::read(file).ok()).and_then(|all| Known::read(&all, microphone));
        if let Some(known) = known {
            apart.rooms.push(Room { late: known.late, shape: known.shape, ..Room::default() });
            (apart.levels, apart.bend, apart.told) = (known.levels, known.bend, usize::MAX / 2);
        }
        apart
    }

    /// Another microphone: another room.
    pub fn moved(&mut self, microphone: &str) {
        self.keeps();
        *self = Apart::new(microphone, self.file.take());
    }

    /// For the next conversation, once it has shown itself for some seconds.
    fn keeps(&self) {
        let (Some(file), Some(room)) = (&self.file, self.rooms.first()) else { return };
        if self.fits && self.told >= 300 {
            let known = Known { late: room.late, shape: room.shape.clone(), levels: self.levels.clone(), bend: self.bend.clone() };
            // Without it the next conversation begins like the first.
            let _ = std::fs::write(file, known.write(&self.microphone));
        }
    }

    /// It is another room than the one that was known.
    fn forgets(&mut self) {
        self.rooms.clear();
        (self.levels, self.bend, self.loudest, self.told, self.fits) = (Levels::default(), Bend::default(), [1e-7; BANDS], self.sounded, false);
    }

    /// It knows what its own voice sounds like here.
    pub fn is_ready(&self) -> bool {
        self.fits || self.apart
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
        self.rooms.first().filter(|_| self.fits).map_or_else(|| self.heard[from..].to_vec(), |room| room.others(&self.heard, from))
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
        self.told = self.told.saturating_add(usize::from(sounds));
        self.silent = if sounds { 0 } else { self.silent.saturating_add(1) };
        self.heard.extend_from_slice(part);
        // Longer than the way through the room, and nothing of it is there.
        if self.silent > 100 {
            self.sounded = 0;
            for room in &mut self.rooms {
                room.own.resize(self.heard.len(), 0.0);
                (room.soon, room.long) = ([0.0; BANDS], [0.0; BANDS]);
            }
            self.rests();
            self.weighs(Some(0.0), voice, false, next);
            return;
        }
        let known = !self.rooms.is_empty();
        if self.sounded >= 20 && self.parts.is_multiple_of(EVERY) || known && !self.fits && self.sounded >= 6 && self.parts.is_multiple_of(2) {
            self.learns(next, voice);
        }
        let floor = self.rest.unwrap_or([2.5e-8; BANDS]).map(|rest| rest * 4.0 + 1e-10);
        for room in &mut self.rooms {
            room.hears(next, voice, &self.bend);
        }
        let mut over = None;
        if self.fits {
            let measured: Vec<Measured> = self.rooms.iter_mut().map(|room| room.measure(&self.heard, &self.levels, &floor)).collect();
            over = measured.iter().map(|now| now.over).reduce(f32::min);
            if let (Some(room), Some(now)) = (self.rooms.first(), measured.first()) {
                self.levels.learn(room, now, &floor, &mut self.loudest);
            }
        } else if self.apart {
            // With a headset nothing of it is there.
            over = Some(Room { own: vec![0.0; self.heard.len()], ..Room::default() }.measure(&self.heard, &self.levels, &floor).over);
        }
        let over = over.filter(|_| self.apart || self.told >= NEW);
        self.weighs(over, voice, sounds, next);
    }

    /// Adds up what is more than usual, and has its own voice become quieter
    /// where that may be somebody.
    fn weighs(&mut self, over: Option<f32>, voice: &OwnVoice, sounds: bool, next: i64) {
        let old = self.heard.len().saturating_sub(HELD);
        self.heard.drain(..old);
        for room in &mut self.rooms {
            room.own.drain(..old.min(room.own.len()));
        }
        self.left.push_back(over);
        if self.left.len() > HELD / PART {
            self.left.pop_front();
        }
        let over = over.unwrap_or(0.0);
        let late = self.rooms.first().map_or(0, |room| room.late) as i64;
        self.hint = (self.hint + over - HINT).clamp(0.0, 12.0 * PERHAPS);
        self.sure = (self.sure + over - USUAL).clamp(0.0, 2.0 * SOMEBODY);
        self.sure_quiet = if voice.was_soft(next - late - 3 * PART as i64) { (self.sure_quiet + over - USUAL).clamp(0.0, 2.0 * SOMEBODY) } else { 0.0 };
        self.vain.retain(|at| self.parts - at < VAIN);
        match &mut self.quieter {
            // It fell silent meanwhile, for them or because it is done.
            Some(_) if !voice.is_soft() || self.silent > 5 => {
                self.quieter = None;
                voice.softer(false);
            }
            Some((since, calm)) => {
                *calm = if over > USUAL { 0 } else { *calm + 1 };
                let long = self.parts - *since;
                if long > LOOKS && *calm > CALM || long > LOOKS_MOST {
                    (self.quieter, self.hint) = (None, 0.0);
                    self.vain.push_back(self.parts);
                    voice.softer(false);
                }
            }
            None if self.heeds && sounds && self.hint > PERHAPS * 2f32.powi(self.vain.len() as i32 - 1).max(1.0) => {
                self.quieter = Some((self.parts, 0));
                voice.softer(true);
            }
            None => {}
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
        if len < 2000 || power(&own) <= LOUD {
            return;
        }
        let (late, sure) = lateness(&own, heard);
        self.nothing = if sure < NOTHING { self.nothing + 1 } else { 0 };
        if sure < SURE && !self.fits {
            if self.sounded >= 60 && !self.rooms.is_empty() {
                self.forgets();
            } else {
                self.apart |= self.rooms.is_empty() && (self.nothing >= LOOKED || self.sounded >= 60 && self.is_calm());
            }
            return;
        }
        self.apart = false;
        let by = evens(&own);
        let heard_even = even(&by, heard);
        let said = |late: usize| voice.said(first - (late + ROOM - 1 + RUN) as i64, next - late as i64);
        // What is left of what was heard if the room begins there.
        let tries = |late: usize, shape: &[f32]| {
            let own = even(&by, &self.bend.bends(&said(late)));
            let made = through(&spectrum(&own, 0), &spectrum(shape, 0), len);
            (late, own, heard_even.iter().zip(made).map(|(h, m)| h - m).collect::<Vec<f32>>())
        };
        let before = self.rooms.first().cloned();
        let shape = before.as_ref().map_or_else(|| vec![0.0; ROOM], |room| room.shape.clone());
        let (late, own, left) = match &before {
            None => tries(late.saturating_sub(LEAD), &shape),
            Some(room) => {
                let known = tries(room.late, &shape);
                // Another lateness has to show that it is better.
                let other = late.saturating_sub(strongest(&shape));
                let other = (sure >= SURE && other != room.late).then(|| tries(other, &shape));
                other.filter(|other| power(&other.2) < power(&known.2) * 0.8).unwrap_or(known)
            }
        };
        let all = |shape: &[f32]| through(&spectrum(&self.bend.bends(&said(late)), 0), &spectrum(shape, 0), len);
        // What was heard until now, with a room that is known since now.
        let since = |shape: &[f32]| {
            let mut own = vec![0.0; self.heard.len() - PART];
            let from = own.len() + PART - len;
            own[from..].copy_from_slice(&all(shape)[..len - PART]);
            Room { late, shape: shape.to_vec(), own, ..Room::default() }
        };
        if !self.fits && before.is_some() {
            // Who speaks beside it stays in what is left: what the room makes
            // of its voice has to go, however little of the whole that is.
            let made: Vec<f32> = heard_even.iter().zip(&left).map(|(h, l)| h - l).collect();
            let (all, less) = (power(&heard_even), power(&heard_even) - power(&left));
            if less > all * 0.2 || less > (power(&made) * 0.5).max(all * 0.02) {
                (self.rooms, self.fits) = (vec![since(&shape)], true);
            } else if self.sounded >= 60 {
                self.forgets();
            }
            return;
        }
        // What does not fit counts less: the person is not its echo.
        let odd: Vec<f32> = left.chunks(PART).map(power).collect();
        let usual = median(odd.clone()) * 0.3 + LOUD;
        let most = odd.iter().map(|o| 1.0 / (o + usual)).fold(0.0, f32::max);
        let weight: Vec<f32> = (0..len).map(|n| 1.0 / (odd[n / PART] + usual) / most).collect();
        // In the first second it follows, and later only where it must.
        let holds = if self.told < 100 { 1e-3 } else { 0.3 };
        let holds = (holds * own[ROOM - 1..].iter().zip(&weight).map(|(s, w)| f64::from(s * s * w)).sum::<f64>() + 1e-9) as f32;
        let shape = fit(&spectrum(&own, 0), &heard_even, shape, &weight, if before.is_some() { 5 } else { 12 }, holds);
        let mut room = before.clone().unwrap_or_else(|| since(&shape));
        (room.late, room.shape) = (late, shape);
        if self.sounded >= 40 {
            let said = said(late);
            let [a, b, c, d] = ways(&said).map(|way| even(&by, &way));
            let shape = spectrum(&room.shape, 0);
            // Two sounds go through the room in one step.
            let two = |a: &[f32], b: &[f32]| {
                let (mut re, mut im) = (vec![0.0; ALL], vec![0.0; ALL]);
                re[..a.len()].copy_from_slice(a);
                im[..b.len()].copy_from_slice(b);
                transform(&mut re, &mut im);
                let made = both(times(&Complex { re, im }, &shape, false));
                (made.re[ROOM - 1..ROOM - 1 + len].to_vec(), made.im[ROOM - 1..ROOM - 1 + len].to_vec())
            };
            let ((a, b), (c, d)) = (two(&a, &b), two(&c, &d));
            let straight = through(&spectrum(&even(&by, &said[RUN..]), 0), &shape, len);
            let left: Vec<f32> = heard_even.iter().zip(&straight).map(|(h, s)| h - s).collect();
            let much = heard_even.iter().zip(&weight).map(|(h, w)| f64::from(h * h * w)).sum::<f64>() + 1e-12;
            self.bend.learn(&[a, b, c, d], &left, &weight, much);
        }
        self.fits = true;
        self.rooms = std::iter::once(room).chain(before).collect();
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
        let more = 1.0 + doubts as f32 / 3.0;
        self.sure > SOMEBODY * more || self.sure_quiet > SOMEBODY_QUIET * more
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

impl Drop for Apart {
    fn drop(&mut self) {
        self.keeps();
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
    use super::super::says::turned;
    use crate::sound::Resampler;
    use crate::talk::natural;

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
        /// How loud, how much the loudspeaker flattens the peaks, and how much
        /// less its cone drives when it is far out.
        loud: f32,
        bends: f32,
        sways: f32,
        /// The microphone's clock runs so much faster.
        drifts: f64,
    }

    /// What the microphone hears of its voice, while that is being made.
    struct Hears {
        hall: Hall,
        way: Vec<f32>,
        much: f32,
        bent: Vec<f32>,
        /// Where the cone is, now and before.
        out: [f32; 2],
        heard: Vec<f32>,
    }

    impl Hall {
        /// `own` is what it will say as loud as ever.
        fn begins(self, own: &[f32]) -> Hears {
            let mut dice = Dice(self.late as u64 + 7);
            let mut way = vec![0.0f32; RATE * self.fades / 1000 / 2];
            for (n, tap) in way.iter_mut().enumerate() {
                *tap = 0.06 * dice.next() * 10f32.powf(-3.0 * n as f32 / (RATE * self.fades / 1000) as f32);
            }
            way[0] = 1.0;
            let mut hears = Hears { hall: self, way, much: 1.0, bent: Vec::new(), out: [0.0; 2], heard: Vec::new() };
            let some = own.len().min(6 * RATE);
            hears.given(&own[..some]);
            hears.until(some);
            let much = self.loud * 0.1 / power(&hears.heard).sqrt();
            Hears { much, bent: Vec::new(), out: [0.0; 2], heard: Vec::new(), ..hears }
        }
    }

    impl Hears {
        fn given(&mut self, sound: &[f32]) {
            let holds = (-2.0 * std::f32::consts::PI * 250.0 / RATE as f32).exp();
            for s in sound {
                let out = 4.0 * (1.0 - holds).powi(2) * s + 2.0 * holds * self.out[0] - holds * holds * self.out[1];
                self.out = [out, self.out[0]];
                let far = out * self.hall.sways;
                self.bent.push((s - self.hall.bends * s * s * s * 10.0) * (1.0 - 1.5 * (far * far).min(0.5)) * (1.0 - 0.4 * far.clamp(-1.0, 1.0)));
            }
        }

        fn until(&mut self, end: usize) {
            let late = self.hall.late * RATE / 1000;
            for n in self.heard.len()..end {
                let came = (n + 1).saturating_sub(late).min(self.bent.len());
                self.heard.push(self.way.iter().zip(self.bent[..came].iter().rev()).map(|(w, s)| w * s).sum::<f32>());
            }
        }

        /// One sample of the microphone.
        fn at(&mut self, n: usize) -> f32 {
            let place = n as f64 * (1.0 + self.hall.drifts);
            let (whole, part) = (place as usize, place.fract() as f32);
            self.until(whole + 2);
            (self.heard[whole] * (1.0 - part) + self.heard[whole + 1] * part) * self.much
        }
    }

    const HALLS: [Hall; 6] = [
        Hall { late: 20, fades: 150, loud: 1.0, bends: 0.0, sways: 0.0, drifts: 0.0 },
        Hall { late: 45, fades: 300, loud: 1.0, bends: 0.2, sways: 0.0, drifts: 0.0 },
        Hall { late: 120, fades: 400, loud: 0.5, bends: 0.1, sways: 0.0, drifts: 50e-6 },
        Hall { late: 200, fades: 250, loud: 1.0, bends: 0.1, sways: 0.3, drifts: -100e-6 },
        // A small loudspeaker turned up too far: a fifth of it is bent.
        Hall { late: 60, fades: 300, loud: 1.0, bends: 0.0, sways: 0.7, drifts: 0.0 },
        // A headset: next to nothing comes back.
        Hall { late: 30, fades: 100, loud: 0.0001, bends: 0.0, sways: 0.0, drifts: 0.0 },
    ];

    type Detector<'a> = &'a mut dyn FnMut(&[f32]) -> f32;

    /// What came of it.
    #[derive(Default)]
    struct Stood {
        /// When somebody was noticed.
        noticed: Vec<usize>,
        /// What was heard of them the first time.
        heard: Vec<f32>,
        /// So often its own voice became quieter.
        quieter: usize,
    }

    /// Meccha says `own` after a second of silence, and somebody else says
    /// `person`. Each time somebody is noticed it is a doubt, as if nobody had
    /// been there. `file`: what is known of the room from before.
    fn stands(hall: Hall, own: &[f32], person: &[f32], mut detector: Option<Detector>, file: Option<PathBuf>) -> Stood {
        let (voice, mut apart, mut dice) = (OwnVoice::default(), Apart::new("a microphone", file), Dice(3));
        let mut said = vec![0.0; RATE];
        said.extend_from_slice(own);
        let mut hears = hall.begins(own);
        hears.given(&said[..RATE]);
        let (mut stood, mut loudness, mut was) = (Stood::default(), 1.0, false);
        // As the engine does it: only what the detector takes for speech.
        let (mut frames, mut spoke) = (Vec::new(), None);
        // The loudspeaker is given a tenth of a second ahead.
        let mut given = RATE;
        for end in (PART..=said.len()).step_by(PART) {
            while end >= RATE && given < (end + RATE / 10).min(said.len()) {
                let next = (given + 2 * PART).min(said.len());
                let sound = turned(&said[given..next], &mut loudness, voice.is_soft());
                voice.turns(loudness < 1.0);
                voice.says_at(end as i64, RATE as u32, &sound);
                hears.given(&sound);
                given = next;
            }
            let sound: Vec<f32> = (end - PART..end).map(|n| hears.at(n) + person.get(n).unwrap_or(&0.0) + 0.0002 * dice.next()).collect();
            let shaken = ((dice.next() + 1.0) * 70.0) as i64;
            let clean = apart.hear_at(end as i64 + shaken, &sound, &voice);
            stood.quieter += usize::from(voice.is_soft() && !was);
            was = voice.is_soft();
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
            if stood.noticed.last().is_none_or(|last| end - last > 2 * RATE) && speech && apart.is_somebody(voice.doubts()) {
                voice.doubt();
                stood.noticed.push(end);
                if stood.heard.is_empty() {
                    stood.heard = apart.since_they_began();
                }
            }
        }
        stood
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
            let noticed = stands(hall, &speech(n as u64 + 1, 190.0, 40), &[], None, None).noticed;
            assert!(noticed.is_empty(), "{hall:?}: at {:?}", noticed.iter().map(|at| *at as f32 / RATE as f32).collect::<Vec<_>>());
        }
    }

    /// From the second second on: before that a new room is not known enough.
    #[test]
    fn somebody_who_speaks_over_it_is_noticed_and_understood() {
        let mut took = Vec::new();
        for (n, hall) in HALLS.into_iter().enumerate() {
            for (k, begins) in [2.7f32, 3.4, 4.1, 6.0].into_iter().enumerate() {
                let own = speech(n as u64 + 11, 190.0, 8);
                let words = speech((10 * n + k) as u64 + 50, 110.0, 2);
                let from = (begins * RATE as f32) as usize;
                let mut person = vec![0.0; from];
                person.extend_from_slice(&words);
                let Stood { noticed, heard, .. } = stands(hall, &own, &person, None, None);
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
        assert!(took[took.len() / 2] <= 250 && took[took.len() - 1] <= 700, "{took:?}");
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
        let mut voices = vec![("the system's voice", read(answer.into()))];
        if let (Some(she), true) = (natural::speaker(natural::DEFAULT), natural::installed()) {
            let (mut said, mut rate) = (Vec::new(), 0);
            for sentence in std::env::var("MECCHA_EARS_TEXT").unwrap().split_inclusive(". ") {
                natural::say(she, sentence, &mut |at, sound| {
                    rate = at;
                    said.extend_from_slice(sound);
                    true
                })
                .unwrap();
                said.extend(vec![0.0; rate as usize / 4]);
            }
            let sound = Resampler::new(rate).push(&said);
            let loud = 0.1 / power(&sound).sqrt();
            voices.push((she.name, sound.iter().map(|s| s * loud).collect()));
        }
        let mut questions: Vec<_> = std::fs::read_dir(questions).unwrap().map(|file| file.unwrap().path()).collect();
        questions.sort();
        let questions: Vec<Vec<f32>> = questions.into_iter().map(read).collect();
        // Side by side: each has a room of its own.
        let questions = &questions;
        let faults: Vec<String> = std::thread::scope(|all| {
            let each: Vec<_> = voices.iter().map(|(who, answer)| all.spawn(move || in_every_room(who, answer, questions))).collect();
            each.into_iter().flat_map(|one| one.join().unwrap()).collect()
        });
        assert!(faults.is_empty(), "{faults:#?}");
    }

    /// The table of one voice, and what is not as it has to be.
    fn in_every_room(who: &str, answer: &[f32], questions: &[Vec<f32>]) -> Vec<String> {
        let mut own = Vec::new();
        for _ in 0..4 {
            own.extend_from_slice(answer);
            own.extend(vec![0.0; RATE * 5 / 2]);
        }
        let engine = crate::Voice::new();
        // Everything after the first time begins with what was learned then.
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("room");
        let stands = |hall: Hall, own: &[f32], person: &[f32]| {
            let Ok(crate::Scribe { mut detector, .. }) = engine.scribe(None) else { panic!("whole_way.rs has fetched the detector") };
            stands(hall, own, person, Some(&mut *detector), Some(file.clone()))
        };
        let mut table = String::from(
            "| room | loudspeaker | nobody taken for somebody, at s | the next time | quieter for nothing, a minute | listens only when silent | somebody noticed after ms | not in 1.5 s | who is 12 dB quieter | not in 1.5 s | silent for keys, in 15 s | for a cough, of 3 | a second person noticed after ms |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|\n",
        );
        let (mut wrong, mut gave_up, mut as_loud, mut loud) = (0, 0, Vec::new(), Vec::new());
        let halls = HALLS[..5].iter().flat_map(|hall| [(*hall, 1.0), (*hall, 3.16)]).chain([(HALLS[5], HALLS[5].loud)]);
        for (hall, louder) in halls {
            let hall = Hall { loud: louder, ..hall };
            // From its first word on to the middle of it.
            let from = |n: usize| RATE + RATE * [1, 4, 9, 16, 30, 47][n] / 10;
            let after = |n: usize, person: &[f32]| {
                let mut there = vec![0.0; from(n)];
                there.extend_from_slice(person);
                let stood = stands(hall, &answer[..(from(n) + RATE).min(answer.len())], &there);
                stood.noticed.into_iter().find(|at| *at > from(n) && *at < from(n) + RATE * 3 / 2).map(|at| (at - from(n)) * 1000 / RATE)
            };
            let often = |much: f32, count: usize| {
                let quiet = |words: &Vec<f32>| words.iter().map(|s| s * much).collect::<Vec<f32>>();
                let mut late: Vec<usize> = questions.iter().cycle().enumerate().take(count).filter_map(|(n, words)| after(n, &quiet(words))).collect();
                late.sort_unstable();
                (count - late.len(), late)
            };
            let _ = std::fs::remove_file(&file);
            let (first, then) = (stands(hall, &own, &[]), stands(hall, &own, &[]));
            let given_up = first.noticed.len().max(then.noticed.len()) >= 3;
            let quieter = (first.quieter + then.quieter) as f32 / (2.0 * own.len() as f32 / RATE as f32 / 60.0);
            let ((missed, late), (quiet_missed, quiet)) = (often(1.0, 6), often(0.25, 6));
            let typed = stands(hall, &answer[..(15 * RATE).min(answer.len())], &keys(15)).noticed.len();
            let coughed = (0..3).filter(|n| after(*n, &cough()).is_some()).count();
            let second = after(2, &questions.concat().iter().map(|s| s * 0.4).collect::<Vec<f32>>());
            let at = |noticed: &[usize]| noticed.iter().map(|at| format!("{:.1}", *at as f32 / RATE as f32 - 1.0)).collect::<Vec<String>>().join(" ");
            let row = format!(
                "| {} ms, fades in {} ms{} | {} | {} | {} | {quieter:.1} | {} | {late:?} | {missed} of 6 | {quiet:?} | {quiet_missed} of 6 | {typed} | {coughed} | {} |\n",
                hall.late, hall.fades, if hall.sways > 0.5 { ", turned up too far" } else { "" }, if louder > 1.0 { "10 dB louder" } else if louder < 0.1 { "a headset" } else { "as loud" }, at(&first.noticed), at(&then.noticed), if given_up { "yes" } else { "no" }, second.map_or("no".into(), |ms| ms.to_string())
            );
            print!("{who}: {row}");
            table += &row;
            wrong += first.noticed.len() + then.noticed.len();
            gave_up += usize::from(given_up);
            let all = if louder > 1.0 { &mut loud } else { &mut as_loud };
            all.extend(late);
            all.extend(vec![usize::MAX; missed]);
        }
        let mut faults = Vec::new();
        let mut fault = |is: bool, what: String| if is { faults.push(format!("{who}: {what}")) };
        table += &format!("\nNobody taken for somebody {wrong} times in 22 times {} s of its voice; given up in {gave_up} of 11.", own.len() / RATE);
        for (all, within, of) in [(&mut as_loud, 400, "as loud as the person"), (&mut loud, 600, "10 dB louder")] {
            all.sort_unstable();
            let ms = |at: usize| if all[at] == usize::MAX { "never in 1.5 s".into() } else { format!("after {} ms", all[at]) };
            let soon = all.iter().filter(|ms| **ms <= within).count();
            let told = format!("{of}: {soon} of {} within {within} ms, half of them {}, nine of ten {}, the last {}", all.len(), ms(all.len() / 2), ms(all.len() * 9 / 10), ms(all.len() - 1));
            table += &format!(" {told}.");
            // 23 of 24.
            fault((all.len() - soon) * 24 > all.len(), told);
        }
        table += "\n";
        fault(wrong > 0, format!("nobody taken for somebody {wrong} times"));
        fault(gave_up > 0, format!("given up in {gave_up} rooms"));
        println!("{table}");
        if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new().append(true).create(true).open(summary).unwrap();
            writeln!(file, "### Its own voice in every room: {who}, {}\n\n{table}", std::env::consts::OS).unwrap();
        }
        faults
    }

    /// It would be a word of theirs, sent to the agent.
    #[test]
    fn the_sound_that_says_ready_is_no_word_in_every_room() {
        let Ok(crate::Scribe { mut detector, .. }) = crate::Voice::new().scribe(None) else { return println!("not run: no detector") };
        let ready = Resampler::new(crate::play::READY_RATE).push(&crate::play::ready());
        for hall in HALLS {
            // Alone, in the silence before and after it.
            let mut hears = hall.begins(&ready);
            hears.given(&ready);
            hears.given(&[0.0; 2 * RATE]);
            let sound: Vec<f32> = (0..2 * RATE).map(|n| n.checked_sub(RATE / 2).map_or(0.0, |n| hears.at(n))).collect();
            let most = sound.chunks_exact(crate::vad::FRAME).map(|frame| detector(frame)).fold(0.0_f32, f32::max);
            println!("{} ms late, as loud as {}: speech {most:.2}", hall.late, hall.loud);
            assert!(most < crate::live::SPEECH, "{most}");
        }
    }

    /// Ten times a second beside everything else.
    #[test]
    fn it_takes_little_time() {
        let own = speech(5, 190.0, 10);
        let began = Instant::now();
        let hall = Hall { fades: 20, ..HALLS[1] };
        stands(hall, &own, &[], None, None);
        println!("ten seconds took {:?}", began.elapsed());
        assert!(began.elapsed().as_secs_f32() < 5.0, "{:?}", began.elapsed());
    }
}
