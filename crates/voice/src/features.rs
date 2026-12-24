//! What the speech model hears: 128 log-mel energies every 10 ms, each band
//! brought to mean 0 and deviation 1 over the clip (NeMo's front end, which
//! the model was trained on).

use std::f64::consts::PI;
use std::sync::OnceLock;

/// Samples per second for everything after the resampler.
pub const RATE: usize = 16_000;
pub const BANDS: usize = 128;
/// Samples per frame.
pub const HOP: usize = 160;
const FFT: usize = 512;
const WINDOW: usize = 400;
/// Bins of the power spectrum.
const BINS: usize = FFT / 2 + 1;

struct Tables {
    window: Vec<f32>,
    /// For each band its first bin and its weights.
    filters: Vec<(usize, Vec<f32>)>,
    cos: Vec<f32>,
    sin: Vec<f32>,
}

/// The Slaney mel scale: linear below 1 kHz, logarithmic above.
fn mel_to_hz(mel: f64) -> f64 {
    if mel < 15.0 {
        mel * 200.0 / 3.0
    } else {
        1000.0 * ((mel - 15.0) * 6.4f64.ln() / 27.0).exp()
    }
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let top = 15.0 + 27.0 * (RATE as f64 / 2000.0).ln() / 6.4f64.ln();
        let edge = |i: usize| mel_to_hz(top * i as f64 / (BANDS + 1) as f64);
        let filters = (0..BANDS)
            .map(|band| {
                let (low, mid, high) = (edge(band), edge(band + 1), edge(band + 2));
                let weight = |bin: usize| {
                    let hz = bin as f64 * RATE as f64 / FFT as f64;
                    ((hz - low) / (mid - low)).min((high - hz) / (high - mid)).max(0.0) * 2.0 / (high - low)
                };
                let first = (0..BINS).find(|&b| weight(b) > 0.0).unwrap_or(0);
                (first, (first..BINS).map(weight).take_while(|w| *w > 0.0).map(|w| w as f32).collect())
            })
            .collect();
        let angle = |i: usize| -2.0 * PI * i as f64 / FFT as f64;
        Tables {
            window: (0..WINDOW).map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / (WINDOW - 1) as f64).cos()) as f32).collect(),
            filters,
            cos: (0..FFT / 2).map(|i| angle(i).cos() as f32).collect(),
            sin: (0..FFT / 2).map(|i| angle(i).sin() as f32).collect(),
        }
    })
}

/// In-place radix-2 transform; the input is already in bit-reversed order.
fn transform(t: &Tables, re: &mut [f32; FFT], im: &mut [f32; FFT]) {
    let mut half = 1;
    while half < FFT {
        for start in (0..FFT).step_by(2 * half) {
            for j in 0..half {
                let (c, s) = (t.cos[j * FFT / 2 / half], t.sin[j * FFT / 2 / half]);
                let (a, b) = (start + j, start + j + half);
                let (r, i) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - r, im[a] - i);
                re[a] += r;
                im[a] += i;
            }
        }
        half *= 2;
    }
}

/// Features of `sound` (16 kHz, mono, -1 to 1), one band after the other:
/// `BANDS` rows of `frames` values. Returns the values and `frames`.
pub fn log_mel(sound: &[f32]) -> (Vec<f32>, usize) {
    let t = tables();
    let frames = sound.len() / HOP;
    let mut out = vec![0f32; BANDS * frames];
    // Pre-emphasis lifts the high frequencies.
    let emphasized = |i: usize| if i == 0 { sound[0] } else { sound[i] - 0.97 * sound[i - 1] };
    for frame in 0..frames {
        let (mut re, mut im) = ([0f32; FFT], [0f32; FFT]);
        for (j, weight) in t.window.iter().enumerate() {
            let at = (frame * HOP + j).wrapping_sub(WINDOW / 2);
            if at < sound.len() {
                let slot = (j + (FFT - WINDOW) / 2).reverse_bits() >> (usize::BITS - FFT.trailing_zeros());
                re[slot] = emphasized(at) * weight;
            }
        }
        transform(t, &mut re, &mut im);
        for (band, (first, weights)) in t.filters.iter().enumerate() {
            let power: f32 = weights.iter().zip(*first..).map(|(w, b)| w * (re[b] * re[b] + im[b] * im[b])).sum();
            out[band * frames + frame] = (power + 2f32.powi(-24)).ln();
        }
    }
    for row in out.chunks_mut(frames.max(1)) {
        let mean = row.iter().map(|v| *v as f64).sum::<f64>() / frames as f64;
        let spread = row.iter().map(|v| (*v as f64 - mean).powi(2)).sum::<f64>() / (frames as f64 - 1.0).max(1.0);
        let scale = 1.0 / (spread.sqrt() + 1e-5);
        row.iter_mut().for_each(|v| *v = ((*v as f64 - mean) * scale) as f32);
    }
    (out, frames)
}
