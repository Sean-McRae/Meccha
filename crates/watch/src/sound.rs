//! What a listener hears, as numbers: how loud (the broadcast measure, ITU
//! BS.1770), when things start, how fast the beat is, what pitch, where it is
//! silent or distorted. Works on a stream, so length costs time, not memory.

use crate::times;

/// Bands of the spectrum picture, evenly spaced in octaves.
pub(crate) const BANDS: usize = 96;
pub(crate) const LOWEST: f32 = 40.0;
/// Most steps in time; longer sounds get longer steps.
const STEPS: f64 = 60_000.0;
pub(crate) const FLOOR: f32 = -100.0;
/// Below this a listener hears nothing.
const SILENT: f32 = -55.0;

pub(crate) fn db(power: f32) -> f32 {
    (10.0 * power.max(1e-10).log10()).max(FLOOR)
}

pub(crate) struct Fft {
    n: usize,
    turn: Vec<(f32, f32)>,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        Fft { n, turn: (0..n / 2).map(|k| (-std::f32::consts::TAU * k as f32 / n as f32).sin_cos()).map(|(s, c)| (c, s)).collect() }
    }

    pub fn run(&self, re: &mut [f32], im: &mut [f32]) {
        let n = self.n;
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
            for start in (0..n).step_by(len) {
                for k in 0..len / 2 {
                    let (c, s) = self.turn[k * (n / len)];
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
}

/// Two filters in a row that weigh pitches as the ear does (BS.1770), for any
/// sample rate.
#[derive(Clone)]
struct Weigh {
    b: [[f64; 3]; 2],
    a: [[f64; 2]; 2],
    z: [[f64; 2]; 2],
}

impl Weigh {
    fn new(rate: f64) -> Self {
        let part = |f: f64| (std::f64::consts::PI * f / rate).tan();
        let (k, q) = (part(1681.974450955533), 0.7071752369554196);
        let vh = 10f64.powf(3.999843853973347 / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        let shelf = ([(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0], [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0]);
        let (k, q) = (part(38.13547087602444), 0.5003270373238773);
        let a0 = 1.0 + k / q + k * k;
        let high = ([1.0, -2.0, 1.0], [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0]);
        Weigh { b: [shelf.0, high.0], a: [shelf.1, high.1], z: [[0.0; 2]; 2] }
    }

    fn next(&mut self, x: f64) -> f64 {
        let mut x = x;
        for i in 0..2 {
            let y = self.b[i][0] * x + self.z[i][0];
            self.z[i][0] = self.b[i][1] * x - self.a[i][0] * y + self.z[i][1];
            self.z[i][1] = self.b[i][2] * x - self.a[i][1] * y;
            x = y;
        }
        x
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Hit {
    pub at: f64,
    /// How far the level jumps, averaged over all pitches, in dB.
    pub rise: f32,
    pub hz: f32,
    pub level: f32,
}

pub(crate) struct Heard {
    pub seconds: f64,
    pub step: f64,
    /// By step: level in dB, lowest and highest sample.
    pub level: Vec<f32>,
    pub wave: Vec<(f32, f32)>,
    /// By step, dB in each band; and the strongest pitch with its share.
    pub bands: Vec<[f32; BANDS]>,
    pub pitch: Vec<(f32, f32)>,
    pub top: f32,
    pub lufs: Option<f32>,
    pub peak: f32,
    pub hits: Vec<Hit>,
    /// Beats a minute and how clear they are, 0 to 1.
    pub tempo: Option<(f32, f32)>,
    pub silent: Vec<(f64, f64)>,
    pub clipped: Vec<f64>,
    /// Level of left over right, dB.
    pub lean: Option<f32>,
    /// The highest pitch the bands reach.
    pub high: f32,
}

/// Takes in sound as it comes.
pub(crate) struct Ear {
    rate: f64,
    channels: usize,
    hop: usize,
    size: usize,
    fft: Fft,
    hann: Vec<f32>,
    edges: Vec<f32>,
    /// Mixed to one channel; `gone` samples before it are done with.
    mono: Vec<f32>,
    gone: usize,
    total: usize,
    bands: Vec<[f32; BANDS]>,
    pitch: Vec<(f32, f32)>,
    /// Energy by quarter step, to place a start exactly.
    fine: Vec<f32>,
    wave: Vec<(f32, f32)>,
    weigh: Vec<Weigh>,
    tenth: (f64, usize),
    tenths: Vec<f64>,
    side: [f64; 2],
    flat: Vec<(f32, usize)>,
    clipped: Vec<f64>,
}

impl Ear {
    pub fn new(rate: u32, channels: usize, seconds: f64) -> Ear {
        let rate = rate as f64;
        let quarter = ((rate / 400.0).max(rate * seconds / STEPS / 4.0).round() as usize).max(1);
        let size = ((rate * 0.03) as usize).next_power_of_two().max(128);
        let highest = (rate as f32 / 2.0).min(16_000.0);
        Ear {
            rate,
            channels,
            hop: quarter * 4,
            size,
            fft: Fft::new(size),
            hann: (0..size).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos()).collect(),
            edges: (0..=BANDS).map(|b| LOWEST * (highest / LOWEST).powf(b as f32 / BANDS as f32) * size as f32 / rate as f32).collect(),
            mono: vec![0.0; size / 2],
            gone: 0,
            total: 0,
            bands: Vec::new(),
            pitch: Vec::new(),
            fine: Vec::new(),
            wave: Vec::new(),
            weigh: vec![Weigh::new(rate); channels],
            tenth: (0.0, 0),
            tenths: Vec::new(),
            side: [0.0; 2],
            flat: vec![(0.0, 0); channels],
            clipped: Vec::new(),
        }
    }

    /// Whole frames of interleaved samples.
    pub fn hear(&mut self, samples: &[f32]) {
        let tenth = (self.rate / 10.0) as usize;
        for frame in samples.chunks_exact(self.channels) {
            let mut sum = 0.0;
            for (c, s) in frame.iter().enumerate() {
                let s = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
                sum += s;
                let w = self.weigh[c].next(s as f64);
                self.tenth.0 += w * w;
                if self.channels == 2 {
                    self.side[c] += (s * s) as f64;
                }
                // A flat top at full level: the peak was cut off.
                let flat = &mut self.flat[c];
                *flat = if s.abs() >= 0.98 && s == flat.0 { (s, flat.1 + 1) } else { (s, 1) };
                if flat.1 == 6 {
                    self.clipped.push(self.total as f64 / self.rate);
                }
            }
            let s = sum / self.channels as f32;
            self.tenth.1 += 1;
            if self.tenth.1 == tenth.max(1) {
                self.tenths.push(self.tenth.0 / self.tenth.1 as f64);
                self.tenth = (0.0, 0);
            }
            if self.total.is_multiple_of(self.hop / 4) {
                self.fine.push(0.0);
            }
            if self.total.is_multiple_of(self.hop) {
                self.wave.push((s, s));
            }
            if let (Some(e), Some(w)) = (self.fine.last_mut(), self.wave.last_mut()) {
                *e += s * s;
                *w = (w.0.min(s), w.1.max(s));
            }
            self.total += 1;
            self.mono.push(s);
        }
        self.steps();
    }

    fn steps(&mut self) {
        let (mut re, mut im) = (vec![0.0f32; self.size], vec![0.0f32; self.size]);
        let scale = 1.0 / (self.size as f32 * self.size as f32 / 8.0) / 1.5;
        loop {
            let start = self.bands.len() * self.hop - self.gone;
            if start + self.size > self.mono.len() {
                // Step sizes above the window leave the buffer behind.
                let drop = start.min(self.mono.len());
                self.mono.drain(..drop);
                self.gone += drop;
                return;
            }
            for (i, s) in self.mono[start..start + self.size].iter().enumerate() {
                (re[i], im[i]) = (s * self.hann[i], 0.0);
            }
            self.fft.run(&mut re, &mut im);
            let power: Vec<f32> = (0..self.size / 2).map(|k| (re[k] * re[k] + im[k] * im[k]) * scale).collect();
            let mut row = [FLOOR; BANDS];
            for (b, out) in row.iter_mut().enumerate() {
                let (lo, hi) = (self.edges[b], self.edges[b + 1]);
                let sum: f32 = if hi - lo < 1.0 {
                    // Narrower than one step of the spectrum: read between.
                    let (mid, k) = ((lo + hi) / 2.0, ((lo + hi) / 2.0) as usize);
                    let at = |k: usize| power.get(k).copied().unwrap_or(0.0);
                    (at(k) * (1.0 - mid.fract()) + at(k + 1) * mid.fract()) * (hi - lo)
                } else {
                    power[(lo as usize).min(power.len())..(hi as usize).min(power.len())].iter().sum()
                };
                *out = db(sum);
            }
            self.bands.push(row);
            let first = ((50.0 * self.size as f64 / self.rate) as usize).max(1);
            let all: f32 = power[first..].iter().sum::<f32>().max(1e-12);
            let k = (first..power.len() - 1).max_by(|a, b| power[*a].total_cmp(&power[*b])).unwrap_or(first);
            let (l, m, r) = (power[k - 1].max(1e-12).ln(), power[k].max(1e-12).ln(), power[k + 1].max(1e-12).ln());
            let bend = l - 2.0 * m + r;
            let shift = if bend.abs() > 1e-6 { (0.5 * (l - r) / bend).clamp(-0.5, 0.5) } else { 0.0 };
            let near: f32 = power[k.saturating_sub(2)..(k + 3).min(power.len())].iter().sum();
            self.pitch.push(((k as f32 + shift) * self.rate as f32 / self.size as f32, near / all));
        }
    }

    pub fn finish(mut self) -> Result<Heard, String> {
        if self.total == 0 {
            return Err("there are no samples in this part of the sound".into());
        }
        self.mono.extend(std::iter::repeat_n(0.0, self.size));
        self.steps();
        let steps = self.wave.len().min(self.bands.len());
        self.bands.truncate(steps);
        self.pitch.truncate(steps);
        self.wave.truncate(steps);
        let step = self.hop as f64 / self.rate;
        let quarter = self.hop as f32 / 4.0;
        let level: Vec<f32> = self.fine.chunks(4).map(|q| db(q.iter().sum::<f32>() / (q.len() as f32 * quarter))).take(steps).collect();
        let seconds = self.total as f64 / self.rate;
        let mut silent: Vec<(f64, f64)> = Vec::new();
        for i in (0..level.len()).filter(|i| level[*i] < SILENT) {
            let (a, b) = (i as f64 * step, ((i + 1) as f64 * step).min(seconds));
            match silent.last_mut() {
                Some(s) if a - s.1 < 0.03 => s.1 = b,
                _ => silent.push((a, b)),
            }
        }
        silent.retain(|s| s.1 - s.0 >= 0.25 || s.1 - s.0 >= seconds * 0.98);
        let rise = rises(&self.bands);
        let hits = self.hits(&rise, &level, step);
        let tempo = tempo(&rise, step, hits.len());
        // Many cut peaks close together are one place.
        self.clipped.sort_by(f64::total_cmp);
        let lean = (self.channels == 2 && self.side[0] + self.side[1] > 0.0).then(|| db((self.side[0] / self.total as f64) as f32) - db((self.side[1] / self.total as f64) as f32));
        let peak = self.wave.iter().map(|w| w.0.abs().max(w.1.abs())).fold(0.0, f32::max);
        Ok(Heard {
            seconds,
            step,
            top: self.bands.iter().flatten().copied().fold(FLOOR, f32::max),
            lufs: loudness(&self.tenths),
            level,
            wave: self.wave,
            bands: self.bands,
            pitch: self.pitch,
            peak: db(peak * peak),
            hits,
            tempo,
            silent,
            clipped: self.clipped,
            lean,
            high: (self.rate as f32 / 2.0).min(16_000.0),
        })
    }

    fn hits(&self, rise: &[f32], level: &[f32], step: f64) -> Vec<Hit> {
        let mut out: Vec<Hit> = Vec::new();
        let around = ((0.4 / step) as usize).max(3);
        let near = ((0.03 / step).round() as usize).max(1);
        let fine = |i: usize| db(self.fine.get(i).copied().unwrap_or(0.0) / (self.hop as f32 / 4.0)).max(-70.0);
        let mut sorted = Vec::new();
        for i in 0..rise.len() {
            let r = rise[i];
            if r < 2.0 || rise[i.saturating_sub(near)..(i + near + 1).min(rise.len())].iter().any(|o| *o > r) {
                continue;
            }
            sorted.clear();
            sorted.extend_from_slice(&rise[i.saturating_sub(around)..(i + around).min(rise.len())]);
            sorted.sort_by(f32::total_cmp);
            if r < sorted[sorted.len() / 2] * 1.8 + 1.5 {
                continue;
            }
            // The place where the energy itself jumps most.
            let from = (i * 4).saturating_sub(near * 4);
            let jump = |k: usize| fine(k).max(fine(k + 1)) - if k == 0 { -70.0 } else { fine(k - 1).max(if k > 1 { fine(k - 2) } else { -70.0 }) };
            let k = (from..i * 4 + near * 4 + 4).filter(|k| *k < self.fine.len()).max_by(|a, b| jump(*a).total_cmp(&jump(*b)).then(b.cmp(a))).unwrap_or(i * 4);
            // Where the sound is cut off, its spectrum splashes: no start.
            if i as f64 * step > self.total as f64 / self.rate - self.size as f64 / self.rate && jump(k) < 6.0 {
                continue;
            }
            let at = if jump(k) > 1.0 { k as f64 * step / 4.0 } else { i as f64 * step };
            if out.last().is_some_and(|h| at - h.at < 0.045) {
                continue;
            }
            // Its pitch and level just after the start.
            let after = (at / step).round() as usize + ((0.03 / step).round() as usize).max(1);
            let after = after.min(self.pitch.len() - 1);
            let (hz, share) = self.pitch[after];
            let end = (after + 2 * near).min(level.len());
            out.push(Hit { at, rise: r, hz: if share > 0.25 { hz } else { 0.0 }, level: level[(at / step) as usize..end.max((at / step) as usize + 1).min(level.len())].iter().copied().fold(FLOOR, f32::max) });
        }
        out
    }
}

/// How much the spectrum rises from step to step, in dB.
fn rises(bands: &[[f32; BANDS]]) -> Vec<f32> {
    let heard = |i: Option<usize>, b: usize| i.map_or(-70.0, |i| bands[i][b].max(-70.0));
    (0..bands.len()).map(|i| (0..BANDS).map(|b| (heard(Some(i), b) - heard(i.checked_sub(2), b)).max(0.0)).sum::<f32>() / BANDS as f32).collect()
}

/// Loudness of the whole, quiet parts left out as BS.1770 says.
fn loudness(tenths: &[f64]) -> Option<f32> {
    let lufs = |p: f64| -0.691 + 10.0 * p.max(1e-12).log10();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let blocks: Vec<f64> = if tenths.len() < 4 { vec![mean(tenths)] } else { tenths.windows(4).map(mean).collect() };
    let loud: Vec<f64> = blocks.into_iter().filter(|p| lufs(*p) > -70.0).collect();
    let gate = lufs(mean(&loud)) - 10.0;
    let kept: Vec<f64> = loud.into_iter().filter(|p| lufs(*p) > gate).collect();
    (!kept.is_empty()).then(|| lufs(mean(&kept)) as f32)
}

/// The beat: the distance in time at which the starts repeat best.
fn tempo(rise: &[f32], step: f64, hits: usize) -> Option<(f32, f32)> {
    if hits < 5 || rise.len() as f64 * step < 2.5 || step > 0.021 {
        return None;
    }
    let part = &rise[..rise.len().min((240.0 / step) as usize)];
    let mean = part.iter().sum::<f32>() / part.len() as f32;
    let x: Vec<f32> = part.iter().map(|r| (r - mean).min(12.0)).collect();
    // Softened, so that players a few milliseconds off still agree.
    let x: Vec<f32> = (0..x.len()).map(|i| (x[i.saturating_sub(1)] + 2.0 * x[i] + x[(i + 1).min(x.len() - 1)]) / 4.0).collect();
    let all: f32 = x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
    let last = ((1.6 / step) as usize * 4).min(x.len() * 3 / 4);
    let like: Vec<f32> = (0..last).map(|lag| x.iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f32>() / (x.len() - lag) as f32 / all.max(1e-9)).collect();
    let at = |lag: f64| -> f32 {
        let k = lag as usize;
        if k + 1 >= like.len() { return 0.0; }
        like[k] * (1.0 - lag.fract() as f32) + like[k + 1] * lag.fract() as f32
    };
    let mut best = (0.0f32, 0.0f32, 0.0f32);
    for tenth in 450..=2100 {
        let bpm = tenth as f32 / 10.0;
        let lag = 60.0 / bpm as f64 / step;
        // One, two and four beats later must all fit; a listener taps nearest 120.
        let four = lag * 4.0 + 1.0 < like.len() as f64;
        let fit = if four { (at(lag) + at(lag * 2.0) + at(lag * 4.0)) / 3.0 } else { (at(lag) + at(lag * 2.0)) / 2.0 };
        let taste = (-0.5 * ((bpm / 120.0).log2() / 0.9).powi(2)).exp();
        if fit * taste > best.0 {
            best = (fit * taste, bpm, fit);
        }
    }
    (best.2 > 0.3).then_some((best.1, best.2.min(1.0)))
}

pub fn note(hz: f32) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let n = (69.0 + 12.0 * (hz / 440.0).log2()).round() as i32;
    format!("{}{}", NAMES[n.rem_euclid(12) as usize], n.div_euclid(12) - 1)
}

impl Heard {
    pub fn steps(&self, from: f64, to: f64) -> std::ops::Range<usize> {
        let n = self.level.len();
        let a = ((from / self.step).round() as usize).min(n);
        a..((to / self.step).round() as usize).clamp(a, n)
    }

    /// Mean level in dB between two times, in the pitches from `low` to `high` Hz.
    pub fn between(&self, from: f64, to: f64, low: f32, high: f32) -> f32 {
        let steps = self.steps(from, to);
        let n = steps.len().max(1) as f32;
        let bands: Vec<usize> = (0..BANDS).filter(|b| (low..high).contains(&self.hz(*b as f32 + 0.5))).collect();
        db(self.bands[steps].iter().map(|row| bands.iter().map(|b| 10f32.powf(row[*b] / 10.0)).sum::<f32>()).sum::<f32>() / n)
    }

    pub fn mean(&self, from: f64, to: f64) -> f32 {
        let steps = self.steps(from, to);
        let n = steps.len().max(1) as f32;
        db(self.level[steps].iter().map(|l| 10f32.powf(l / 10.0)).sum::<f32>() / n)
    }

    /// The pitch at a place on the band scale.
    pub fn hz(&self, band: f32) -> f32 {
        LOWEST * (self.high / LOWEST).powf(band / BANDS as f32)
    }

    pub fn mute(&self) -> bool {
        self.peak < -80.0
    }

    /// `from`: where in the file this part begins.
    pub fn facts(&self, from: f64) -> String {
        if self.mute() {
            return format!("There is a sound track, but it is silent throughout ({:.2} s).", self.seconds);
        }
        let mut out = format!("Loudness {} LUFS over {:.2} s (music streams at about -14, broadcast at -23), highest peak {:.1} dB below full.", self.lufs.map_or("under -70".into(), |l| format!("{l:.1}")), self.seconds, self.peak.abs());
        if let Some(lean) = self.lean.filter(|l| l.abs() >= 1.5) {
            out += &format!(" {} is {:.0} dB louder.", if lean > 0.0 { "Left" } else { "Right" }, lean.abs());
        }
        let spans: Vec<(f64, f64)> = self.silent.iter().map(|s| (s.0 + from, s.1 + from)).collect();
        out += &if spans.is_empty() { "\nSilence: none.".to_string() } else { format!("\nSilence: {}.", crate::spans(&spans)) };
        if self.clipped.is_empty() {
            out += " Clipping: none.";
        } else {
            let mut places: Vec<f64> = Vec::new();
            for t in &self.clipped {
                if places.last().is_none_or(|p| t + from - p > 0.25) {
                    places.push(t + from);
                }
            }
            out += &format!("\nClipping: {} flat tops at full level, from {} s. That is distortion, unless a square wave is meant; lower the level before the limit.", self.clipped.len(), times(&places, 8));
        }
        match self.tempo {
            Some((bpm, clear)) => out += &format!("\nBeat: {bpm:.0} a minute, {} (one beat every {:.3} s; half or double can also be felt).", if clear > 0.6 { "steady" } else { "loose" }, 60.0 / bpm),
            None if self.hits.len() >= 5 => out += "\nBeat: no steady one.",
            None => {}
        }
        let slices = ((self.seconds / 0.25).ceil() as usize).clamp(1, 12);
        out += "\nLevel over time in dB (0 is full): all, low to 250 Hz, middle to 2 kHz, high; strongest pitch; starts\n    from s    all    low    mid   high   pitch  starts";
        for i in 0..slices {
            let (a, b) = (self.seconds * i as f64 / slices as f64, self.seconds * (i + 1) as f64 / slices as f64);
            let steps = self.steps(a, b);
            let loudest = steps.clone().max_by(|x, y| (self.level[*x] + 10.0 * self.pitch[*x].1.max(1e-3).log10()).total_cmp(&(self.level[*y] + 10.0 * self.pitch[*y].1.max(1e-3).log10())));
            let pitch = loudest.filter(|k| self.level[*k] > SILENT && self.pitch[*k].1 > 0.2).map_or("-".into(), |k| format!("{:.0} Hz", self.pitch[k].0));
            out += &format!("\n  {:>8.2} {:>6.0} {:>6.0} {:>6.0} {:>6.0} {pitch:>8} {:>6}", a + from, self.mean(a, b), self.between(a, b, 0.0, 250.0).min(self.mean(a, b)), self.between(a, b, 250.0, 2_000.0).min(self.mean(a, b)), self.between(a, b, 2_000.0, 1e9).min(self.mean(a, b)), self.hits.iter().filter(|h| h.at >= a && h.at < b).count());
        }
        if self.hits.is_empty() {
            return out + "\nSounds that start: none stands out.";
        }
        const LISTED: usize = 40;
        out += &format!("\nSounds that start: {}{}: time in s, level, strongest pitch\n ", self.hits.len(), if self.hits.len() > LISTED { format!(", the {LISTED} clearest") } else { String::new() });
        let mut listed: Vec<&Hit> = self.hits.iter().collect();
        listed.sort_by(|a, b| b.rise.total_cmp(&a.rise));
        listed.truncate(LISTED);
        listed.sort_by(|a, b| a.at.total_cmp(&b.at));
        out + &listed.iter().map(|h| format!(" {}{:.2} ({:.0} dB{})", if from > 0.0 && h.at < 0.01 { "already sounding at " } else { "" }, h.at + from, h.level, if h.hz > 0.0 { format!(", {:.0} Hz {}", h.hz, note(h.hz)) } else { ", noise".into() })).collect::<Vec<_>>().join(";")
    }
}
