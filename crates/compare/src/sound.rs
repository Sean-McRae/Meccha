//! WAV sound: length, level over time and level by pitch, which is what a
//! listener hears as "the same" or "not the same".

use crate::set::Trait;
use crate::{percent, Report, TOP};

/// Slices in time and bands in pitch (octaves from 62.5 Hz).
const SLICES: usize = 16;
const EDGES: [f32; 9] = [62.5, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0];
const WINDOW: usize = 2_048;

pub fn is_wav(bytes: &[u8]) -> bool {
    bytes.len() > 44 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE"
}

struct Sound {
    rate: u32,
    channels: u16,
    mono: Vec<f32>,
}

fn decode(bytes: &[u8]) -> Result<Sound, String> {
    let (mut at, mut format) = (12, None);
    while at + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &bytes[at + 8..(at + 8).saturating_add(size).min(bytes.len())];
        if &bytes[at..at + 4] == b"fmt " && body.len() >= 16 {
            let u16_at = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
            let mut code = u16_at(0);
            if code == 0xFFFE && body.len() >= 26 {
                code = u16_at(24);
            }
            format = Some((code, u16_at(2).max(1), u32::from_le_bytes(body[4..8].try_into().unwrap()).max(1), u16_at(14)));
        } else if &bytes[at..at + 4] == b"data" {
            let (code, channels, rate, bits) = format.ok_or("a WAV file without a format")?;
            let width = (bits / 8).max(1) as usize;
            let sample = |s: &[u8]| match (code, bits) {
                (1, 8) => (s[0] as f32 - 128.0) / 128.0,
                (1, 16) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32_768.0,
                (1, 24) => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
                (1, 32) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
                (3, 32) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                _ => f32::NAN,
            };
            let mono: Vec<f32> = body.chunks_exact(width * channels as usize).map(|f| f.chunks_exact(width).map(sample).sum::<f32>() / channels as f32).collect();
            if mono.iter().any(|s| s.is_nan()) {
                return Err(format!("this WAV encoding is not read here (format {code}, {bits} bits); convert it to 16-bit PCM first"));
            }
            return Ok(Sound { rate, channels, mono });
        }
        at = (at + 8).saturating_add(size).saturating_add(size & 1);
    }
    Err("a WAV file without sound".into())
}

fn db(power: f32) -> f32 {
    (10.0 * power.max(1e-9).log10()).max(-90.0)
}

/// In-place radix-2 FFT.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let step = -std::f32::consts::TAU / len as f32;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (s, c) = (step * k as f32).sin_cos();
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - tr, im[a] - ti);
                re[a] += tr;
                im[a] += ti;
            }
        }
        len <<= 1;
    }
}

struct Heard {
    seconds: f32,
    /// dB, by time slice and pitch band.
    levels: Vec<[f32; 8]>,
    loudness: f32,
    strongest: f32,
}

fn listen(sound: &Sound) -> Heard {
    let n = sound.mono.len().max(1);
    let mut levels = vec![[-90.0; 8]; SLICES];
    let mut spectrum = vec![0.0f32; WINDOW / 2];
    for (slice, out) in levels.iter_mut().enumerate() {
        let part = &sound.mono[(slice * n / SLICES).min(sound.mono.len())..((slice + 1) * n / SLICES).min(sound.mono.len())];
        let mut bands = [0.0f32; 8];
        let hops = (part.len() / WINDOW).clamp(1, 24);
        for hop in 0..hops {
            let start = if hops > 1 { hop * (part.len() - WINDOW) / (hops - 1) } else { 0 };
            let (mut re, mut im) = (vec![0.0f32; WINDOW], vec![0.0f32; WINDOW]);
            for (i, s) in part[start..].iter().take(WINDOW).enumerate() {
                re[i] = s * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos());
            }
            fft(&mut re, &mut im);
            for k in 1..WINDOW / 2 {
                let power = (re[k] * re[k] + im[k] * im[k]) / (WINDOW as f32 * WINDOW as f32 / 16.0) / hops as f32;
                spectrum[k] += power;
                let hz = k as f32 * sound.rate as f32 / WINDOW as f32;
                if let Some(b) = EDGES.windows(2).position(|e| hz >= e[0] && hz < e[1]) {
                    bands[b] += power;
                }
            }
        }
        *out = bands.map(db);
    }
    let strongest = spectrum.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(k, _)| k as f32 * sound.rate as f32 / WINDOW as f32).unwrap_or(0.0);
    let loudness = db(sound.mono.iter().map(|s| s * s).sum::<f32>() / n as f32);
    Heard { seconds: sound.mono.len() as f32 / sound.rate as f32, levels, loudness, strongest }
}

fn facts(sound: &Sound, heard: &Heard) -> String {
    format!("{:.2} s, {} Hz, {}, average level {:.1} dB, strongest pitch near {:.0} Hz", heard.seconds, sound.rate, if sound.channels == 1 { "mono".to_string() } else { format!("{} channels", sound.channels) }, heard.loudness, heard.strongest)
}

pub fn measure(bytes: &[u8]) -> Result<Report, String> {
    let sound = decode(bytes)?;
    let heard = listen(&sound);
    let mut out = format!("Sound: {}.\nLevel in dB by time (rows) and pitch (columns, Hz):\n  from s ", facts(&sound, &heard));
    out.push_str(&EDGES[..8].iter().map(|e| format!("{e:>6}")).collect::<String>());
    for (i, row) in heard.levels.iter().enumerate() {
        out.push_str(&format!("\n{:>8.2} {}", heard.seconds * i as f32 / SLICES as f32, row.iter().map(|v| format!("{v:>6.0}")).collect::<String>()));
    }
    Ok(Report::new(out, 1.0, true))
}

pub fn compare(a: &[u8], b: &[u8]) -> Result<Report, String> {
    let (x, y) = (decode(a)?, decode(b)?);
    let (hx, hy) = (listen(&x), listen(&y));
    if x.rate == y.rate && x.mono == y.mono {
        return Ok(Report::new("Identical sound.".to_string(), 1.0, true));
    }
    // How far apart, in dB, each slice and band is; 30 dB is "not there".
    let mut gaps = Vec::new();
    for (i, (p, q)) in hx.levels.iter().zip(&hy.levels).enumerate() {
        for band in 0..8 {
            let (p, q) = (p[band].max(-60.0), q[band].max(-60.0));
            gaps.push(((p - q).abs(), i, band, p, q));
        }
    }
    let length = hx.seconds.min(hy.seconds) / hx.seconds.max(hy.seconds).max(0.001);
    let likeness = f64::from((1.0 - gaps.iter().map(|g| (g.0 / 30.0).min(1.0)).sum::<f32>() / gaps.len() as f32) * length);
    let mut out = format!("Sound: {} alike.\nreference: {}\nresult:    {}", percent(likeness, false), facts(&x, &hx), facts(&y, &hy));
    // Neighbouring slices that are off in the same band, the same way, are
    // one difference.
    let mut runs: Vec<(f32, usize, usize, usize, f32, f32)> = Vec::new();
    gaps.sort_by_key(|g| (g.2, g.1));
    for (gap, i, band, p, q) in gaps.into_iter().filter(|g| g.0 >= 1.0) {
        match runs.last_mut() {
            Some(r) if r.3 == band && r.2 == i && (r.5 > r.4) == (q > p) => {
                let n = (r.2 - r.1) as f32;
                (r.4, r.5) = ((r.4 * n + p) / (n + 1.0), (r.5 * n + q) / (n + 1.0));
                r.0 += gap;
                r.2 = i + 1;
            }
            _ => runs.push((gap, i, i + 1, band, p, q)),
        }
    }
    runs.sort_by(|p, q| q.0.total_cmp(&p.0));
    for (n, (_, from, to, band, p, q)) in runs.iter().take(TOP).enumerate() {
        let at = |i: usize| hx.seconds * i as f32 / SLICES as f32;
        out.push_str(&format!("\n{}. {:.2}–{:.2} s, {:.0}–{:.0} Hz: reference {p:.0} dB, result {q:.0} dB ({:.0} dB {})", n + 1, at(*from), at(*to), EDGES[*band], EDGES[band + 1], (p - q).abs(), if q > p { "too loud" } else { "too quiet" }));
    }
    Ok(Report::new(out, likeness, false))
}

/// What makes sounds of one kind belong together.
pub fn traits(bytes: &[u8]) -> Result<Vec<Trait>, String> {
    let sound = decode(bytes)?;
    let heard = listen(&sound);
    let level = |slice: &[f32; 8]| db(slice.iter().map(|b| 10f32.powf(b / 10.0)).sum());
    let over: Vec<f64> = heard.levels.iter().map(|s| level(s) as f64).collect();
    let peak = over.iter().copied().fold(-90.0, f64::max);
    let band = |b: usize| heard.levels.iter().map(|s| 10f64.powf(s[b] as f64 / 10.0)).sum::<f64>();
    let all = (0..8).map(band).sum::<f64>().max(1e-9);
    let share = |from: usize, to: usize| (from..to).map(band).sum::<f64>() * 100.0 / all;
    let loudest = over.iter().position(|l| *l == peak).unwrap_or(0) as f64 * 100.0 / SLICES as f64;
    let quiet = over.iter().copied().fold(0.0, f64::min);
    let balance = ["Less of it.", "More of it."];
    Ok(vec![
        Trait::new("length", heard.seconds as f64, (heard.seconds as f64 * 0.08).max(0.02), " s", ["Shorter.", "Longer."]),
        Trait::new("average level", heard.loudness as f64, 2.0, " dB", ["Quieter.", "Louder."]),
        Trait::new("loudest to quietest part", peak - quiet, 4.0, " dB", ["More even over time.", "More rise and fall over time."]),
        Trait::new("where it is loudest", loudest, 10.0, "% in", ["Reach the peak earlier.", "Reach the peak later."]),
        Trait::new("strongest pitch", heard.strongest as f64, 40.0, " Hz", ["Lower.", "Higher."]),
        Trait::new("low share (to 250 Hz)", share(0, 2), 6.0, "%", balance),
        Trait::new("middle share (250 Hz to 2 kHz)", share(2, 5), 6.0, "%", balance),
        Trait::new("high share (above 2 kHz)", share(5, 8), 6.0, "%", balance),
    ])
}
