//! What was heard, small enough to keep, to tell what is different the next
//! time the same sound is heard.

use crate::sound::{db, note, Heard, BANDS};

/// Longer sounds get longer steps.
const STEPS: f64 = 18_000.0;
/// Below this nobody hears a difference.
const DEAF: f32 = -70.0;
/// A step sounds different when all its pitches together moved so far, or
/// two neighbours alone, in dB.
const TOGETHER: f32 = 1.0;
const ALONE: f32 = 6.0;
/// Changes nearer to each other than this are one, in seconds.
const NEAR: f64 = 0.3;

/// The level of every pitch, by steps of a tenth of a second.
#[derive(Clone, Debug)]
pub struct Trace {
    from: f64,
    step: f64,
    high: f32,
    seconds: f64,
    /// Half dB above -100.
    rows: Vec<[u8; BANDS]>,
    /// The pitch heard in each step; 0 where it is noise or silence.
    pitch: Vec<f32>,
}

fn level(v: u8) -> f32 {
    (v as f32 / 2.0 - 100.0).max(DEAF)
}

impl Trace {
    pub(crate) fn of(heard: &Heard, from: f64) -> Trace {
        let step = (heard.seconds / STEPS).max(0.1);
        let rows = (0..(heard.seconds / step).ceil() as usize)
            .map(|i| {
                let steps = heard.steps(i as f64 * step, (i + 1) as f64 * step);
                let n = steps.len().max(1) as f32;
                let mut row = [0; BANDS];
                for (band, out) in row.iter_mut().enumerate() {
                    let mean = db(heard.bands[steps.clone()].iter().map(|r| 10f32.powf(r[band] / 10.0)).sum::<f32>() / n);
                    *out = ((mean + 100.0) * 2.0).round().clamp(0.0, 255.0) as u8;
                }
                row
            })
            .collect();
        let clear = |k: &usize| heard.level[*k] > DEAF && heard.pitch[*k].1 > 0.2;
        let pitch = (0..(heard.seconds / step).ceil() as usize)
            .map(|i| heard.steps(i as f64 * step, (i + 1) as f64 * step).filter(clear).max_by(|a, b| heard.level[*a].total_cmp(&heard.level[*b])).map_or(0.0, |k| heard.pitch[k].0))
            .collect();
        Trace { from, step, high: heard.high, seconds: heard.seconds, rows, pitch }
    }

    pub fn size(&self) -> usize {
        self.rows.len() * BANDS
    }

    /// Level of some steps, and the pitch in the middle of those they have.
    fn sounds(&self, steps: std::ops::Range<usize>) -> String {
        let n = steps.len().max(1) as f32;
        let all = db(self.rows[steps.clone()].iter().flatten().map(|v| 10f32.powf((*v as f32 / 2.0 - 100.0) / 10.0)).sum::<f32>() / n);
        if all <= DEAF {
            return "silent".into();
        }
        let mut heard: Vec<f32> = self.pitch[steps].iter().copied().filter(|hz| *hz > 0.0).collect();
        heard.sort_by(f32::total_cmp);
        match heard.get(heard.len() / 2) {
            Some(hz) => format!("{all:.0} dB, {hz:.0} Hz ({})", note(*hz)),
            None => format!("{all:.0} dB, no clear pitch"),
        }
    }
}

fn differs(a: &[u8; BANDS], b: &[u8; BANDS]) -> bool {
    let apart: Vec<f32> = a.iter().zip(b).map(|(a, b)| (level(*a) - level(*b)).abs()).collect();
    apart.iter().sum::<f32>() / BANDS as f32 > TOGETHER || apart.windows(2).any(|w| w[0].min(w[1]) > ALONE)
}

/// What is different between two hearings of the same part of the same sound.
/// `None` where they cannot be held against each other.
pub fn changed(before: &Trace, now: &Trace) -> Option<String> {
    if before.from != now.from || before.high != now.high {
        return None;
    }
    let length = (before.seconds - now.seconds).abs() >= 0.05;
    let resized = if length { format!("It was {:.2} s long and is now {:.2} s. ", before.seconds, now.seconds) } else { String::new() };
    if before.step != now.step {
        return length.then(|| resized.trim_end().to_string());
    }
    let common = before.rows.len().min(now.rows.len());
    let near = (NEAR / now.step).ceil() as usize;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for i in (0..common).filter(|i| differs(&before.rows[*i], &now.rows[*i])) {
        match spans.last_mut() {
            Some(last) if i <= last.1 + near => last.1 = i + 1,
            _ => spans.push((i, i + 1)),
        }
    }
    if spans.is_empty() {
        return Some(format!("{resized}{}", if length { "Up to where the shorter one ends, no difference was measured in the level of any pitch." } else { "Since the last time it was heard no difference was measured in the level of any pitch." }));
    }
    let steps: usize = spans.iter().map(|s| s.1 - s.0).sum();
    let end = |i: usize| (now.from + i as f64 * now.step).min(now.from + now.seconds.max(before.seconds));
    if steps * 5 > common * 4 {
        return Some(format!("{resized}Since the last time it was heard nearly all of it changed: before {}; now {}.", before.sounds(0..common), now.sounds(0..common)));
    }
    let many = spans.len();
    spans.sort_by_key(|s| std::cmp::Reverse(s.1 - s.0));
    spans.truncate(6);
    spans.sort();
    let mut out = format!("{resized}Since the last time it was heard this changed, by the level of each pitch, to about a tenth of a second:");
    if many > spans.len() {
        out = format!("{resized}Since the last time it was heard {many} stretches changed, the longest of them:");
    }
    for (a, b) in spans {
        out += &format!("\n  {:.1} to {:.1} s: before {}; now {}", end(a), end(b), before.sounds(a..b), now.sounds(a..b));
    }
    Some(out)
}
