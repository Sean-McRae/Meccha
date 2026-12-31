//! A trial, not part of the program: can a small model tell by the voice
//! whether somebody has finished or only stops to think? Each sentence is
//! heard to its end, cut where somebody stops in the middle of it, and its
//! first half spoken as a sentence of its own, whose voice falls as at an end.
//!
//! Only where `MECCHA_TURN_MODELS` (files, one a line) and
//! `MECCHA_TURN_VOICES` (a folder for each voice) are set
//! (`.github/workflows/turn.yml`).

use meccha_voice::features::RATE;
use meccha_voice::live::{Dictation, Timed, Upto, SPEECH};
use meccha_voice::sound::Resampler;
use meccha_voice::talk::turn;
use meccha_voice::vad::FRAME;
use meccha_voice::{DownloadEvent, Readiness, Scribe, Voice};
use rten::{Model, RunOptions, ThreadPool, ValueOrView};
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, Tensor};
use std::f64::consts::PI;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

// ── What the model hears: 80 log-mel bands over the last 8 seconds ──────

const LONG: usize = 8 * RATE;
const BANDS: usize = 80;
const WINDOW: usize = 400;
const HOP: usize = 160;
const FRAMES: usize = LONG / HOP;

fn transform(x: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let n = x.len();
    let turn = |k: usize| (-2.0 * PI * k as f64 / n as f64).sin_cos();
    if n % 2 == 1 {
        return (0..n)
            .map(|k| {
                x.iter().enumerate().fold((0.0, 0.0), |sum, (j, v)| {
                    let (s, c) = turn(j * k % n);
                    (sum.0 + v.0 * c - v.1 * s, sum.1 + v.0 * s + v.1 * c)
                })
            })
            .collect();
    }
    let half = |from: usize| transform(&x.iter().skip(from).step_by(2).copied().collect::<Vec<_>>());
    let (even, odd) = (half(0), half(1));
    let mut out = vec![(0.0, 0.0); n];
    for k in 0..n / 2 {
        let (s, c) = turn(k);
        let (r, i) = (odd[k].0 * c - odd[k].1 * s, odd[k].0 * s + odd[k].1 * c);
        out[k] = (even[k].0 + r, even[k].1 + i);
        out[k + n / 2] = (even[k].0 - r, even[k].1 - i);
    }
    out
}

fn filters() -> Vec<Vec<(usize, f64)>> {
    let hz = |mel: f64| if mel < 15.0 { mel * 200.0 / 3.0 } else { 1000.0 * ((mel - 15.0) * 6.4f64.ln() / 27.0).exp() };
    let top = 15.0 + 27.0 * 8f64.ln() / 6.4f64.ln();
    let edge = |i: usize| hz(top * i as f64 / (BANDS + 1) as f64);
    (0..BANDS)
        .map(|band| {
            let (low, mid, high) = (edge(band), edge(band + 1), edge(band + 2));
            let weight = |bin: usize| {
                let hz = bin as f64 * RATE as f64 / WINDOW as f64;
                ((hz - low) / (mid - low)).min((high - hz) / (high - mid)).max(0.0) * 2.0 / (high - low)
            };
            (0..=WINDOW / 2).map(|bin| (bin, weight(bin))).filter(|(_, w)| *w > 0.0).collect()
        })
        .collect()
}

/// `sound` lies at the end of the 8 seconds, silence before it.
fn features(sound: &[f32], filters: &[Vec<(usize, f64)>]) -> Vec<f32> {
    let sound = &sound[sound.len().saturating_sub(LONG)..];
    let mut all = vec![0f64; LONG - sound.len()];
    all.extend(sound.iter().map(|s| f64::from(*s)));
    let mean = all.iter().sum::<f64>() / LONG as f64;
    let spread = (all.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / LONG as f64 + 1e-7).sqrt();
    all.iter_mut().for_each(|s| *s = (*s - mean) / spread);
    let mirrored = |at: isize| {
        let last = LONG as isize - 1;
        all[(if at < 0 { -at } else if at > last { 2 * last - at } else { at }) as usize]
    };
    let mut out = vec![0f64; BANDS * FRAMES];
    for frame in 0..FRAMES {
        let part: Vec<(f64, f64)> = (0..WINDOW)
            .map(|j| (mirrored((frame * HOP + j) as isize - WINDOW as isize / 2) * (0.5 - 0.5 * (2.0 * PI * j as f64 / WINDOW as f64).cos()), 0.0))
            .collect();
        let bins = transform(&part);
        for (band, weights) in filters.iter().enumerate() {
            let power: f64 = weights.iter().map(|(b, w)| w * (bins[*b].0.powi(2) + bins[*b].1.powi(2))).sum();
            out[band * FRAMES + frame] = power.max(1e-10).log10();
        }
    }
    let floor = out.iter().copied().fold(f64::MIN, f64::max) - 8.0;
    out.iter().map(|v| ((v.max(floor) + 4.0) / 4.0) as f32).collect()
}

struct Judge {
    model: Model,
    filters: Vec<Vec<(usize, f64)>>,
    options: RunOptions,
    /// Milliseconds for the features and for the model, of each time.
    took: Vec<(f64, f64)>,
}

impl Judge {
    fn load(file: &Path) -> Judge {
        let model = Model::load_file(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let names = |ids: &[rten::NodeId]| ids.iter().map(|id| model.node_info(*id).and_then(|n| n.name().map(str::to_string))).collect::<Vec<_>>();
        println!("{}: from {:?} to {:?}", file.display(), names(model.input_ids()), names(model.output_ids()));
        let options = RunOptions::default().with_thread_pool(Some(Arc::new(ThreadPool::with_num_threads(2))));
        Judge { model, filters: filters(), options, took: Vec::new() }
    }

    /// 0 to 1: how sure it is that they have finished.
    fn finished(&mut self, sound: &[f32]) -> f32 {
        let began = Instant::now();
        let features = NdTensor::from_data([1, BANDS, FRAMES], features(sound, &self.filters));
        let made = began.elapsed().as_secs_f64() * 1000.0;
        let input = vec![(self.model.input_ids()[0], ValueOrView::from(features.view()))];
        let out = self.model.run(input, &self.model.output_ids()[..1], Some(self.options.clone())).unwrap();
        let sure: Tensor<f32> = out.into_iter().next().unwrap().try_into().unwrap();
        self.took.push((made, began.elapsed().as_secs_f64() * 1000.0 - made));
        sure.to_vec()[0]
    }
}

// ── The sentences ───────────────────────────────────────────────────────

fn read(path: &Path) -> (u32, Vec<f32>) {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
    let (channels, rate, bits) = (u16::from_le_bytes([bytes[22], bytes[23]]), u32::from_le_bytes(bytes[24..28].try_into().unwrap()), u16::from_le_bytes([bytes[34], bytes[35]]));
    assert_eq!((channels, bits), (1, 16), "{}", path.display());
    (rate, bytes[at..].chunks_exact(2).map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32_768.0).collect())
}

fn write(path: &Path, rate: u32, sound: &[f32]) {
    let size = sound.len() as u32 * 2;
    let mut out = Vec::from(*b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1u16, 1].iter().flat_map(|n| n.to_le_bytes()));
    out.extend([rate, rate * 2].iter().flat_map(|n| n.to_le_bytes()));
    out.extend([2u16, 16].iter().flat_map(|n| n.to_le_bytes()));
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    out.extend(sound.iter().flat_map(|s| ((s * 32_768.0).round() as i16).to_le_bytes()));
    std::fs::write(path, out).unwrap();
}

/// Without the silence around it.
fn trimmed(sound: &[f32]) -> &[f32] {
    let loud = |s: &f32| s.abs() > 0.006;
    &sound[sound.iter().position(loud).unwrap()..=sound.iter().rposition(loud).unwrap()]
}

fn heard(voice: &Voice, sound: &[f32]) -> Vec<Timed> {
    let Ok(Scribe { mut detector, listener }) = voice.scribe(None) else { panic!("the speech model is here") };
    let mut sound = sound.to_vec();
    sound.resize((sound.len() + RATE).next_multiple_of(FRAME), 0.0);
    let speech: Vec<bool> = sound.chunks_exact(FRAME).map(|f| detector(f) > SPEECH).collect();
    let mut dictation = Dictation::new(listener);
    dictation.add(&sound, &speech);
    dictation.take(Upto::End).unwrap()
}

fn plain(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Where the sentence is cut: between the two words, where it is quietest.
fn cut(sound: &[f32], words: &[Timed], first: &str, second: &str) -> Option<usize> {
    let (last, next) = (plain(first.split_whitespace().next_back()?), plain(second.split_whitespace().next()?));
    let at = words.windows(2).position(|w| plain(&w[0].word.text) == last && plain(&w[1].word.text) == next)?;
    let (from, to) = (words[at].to.min(words[at + 1].from) - 0.06, words[at].to.max(words[at + 1].from) + 0.06);
    let piece = RATE / 100;
    let (from, to) = ((from.max(0.0) * 100.0) as usize, ((to * 100.0) as usize).min(sound.len() / piece));
    let loud = |n: usize| sound[n * piece..(n + 1) * piece].iter().map(|s| s * s).sum::<f32>();
    (from..to).min_by(|a, b| loud(*a).total_cmp(&loud(*b))).map(|n| n * piece + piece / 2)
}

fn ready(voice: &Voice) {
    if voice.readiness() == Readiness::Ready {
        return;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (mut download, mut last) = (voice.download(), None);
        while let Some(event) = download.next().await {
            last = Some(event);
        }
        assert_eq!(last, Some(DownloadEvent::Done));
    });
}

const KINDS: [&str; 3] = ["finished", "stops in the middle", "half, spoken as a whole"];

#[test]
fn who_has_finished_is_told_by_the_voice() {
    let (Ok(models), Some(voices)) = (std::env::var("MECCHA_TURN_MODELS"), std::env::var_os("MECCHA_TURN_VOICES")) else {
        return println!("not run: MECCHA_TURN_MODELS is not set");
    };
    let voice = Voice::new();
    ready(&voice);
    let lines: Vec<(&str, &str)> = concat!(include_str!("../../../tests/spoken/halts.txt"), include_str!("../../../tests/spoken/thoughts.txt"))
        .lines()
        .map(|line| line.split_once('|').map(|(a, b)| (a.trim(), b.trim())).unwrap())
        .collect();
    // Of each voice: kind, the words, how long today's rule waits, the sound.
    let mut parts: Vec<(String, usize, String, u128, Vec<f32>)> = Vec::new();
    let mut folders: Vec<_> = std::fs::read_dir(&voices).unwrap().map(|f| f.unwrap().path()).filter(|p| p.is_dir()).collect();
    folders.sort();
    for folder in &folders {
        let name = folder.file_name().unwrap().to_string_lossy().into_owned();
        let mut missed = Vec::new();
        for (n, (first, second)) in lines.iter().enumerate() {
            let at16 = |part: &str| {
                let (rate, sound) = read(&folder.join(format!("{}-{part}.wav", n + 1)));
                let mut change = Resampler::between(rate, RATE as u32);
                let mut sound = change.push(&sound);
                sound.extend(change.finish());
                trimmed(&sound).to_vec()
            };
            let (whole, half) = (at16("whole"), at16("1"));
            let words = heard(&voice, &whole);
            let text = |sound: &[f32]| heard(&voice, sound).iter().map(|w| w.word.text.as_str()).collect::<String>().trim().to_string();
            let mut add = |kind: usize, sound: Vec<f32>| {
                let text = text(&sound);
                let waits = turn::pause(&text).as_millis();
                parts.push((name.clone(), kind, text, waits, sound));
            };
            match cut(&whole, &words, first, second) {
                Some(at) => {
                    // A click would be a sign that nobody gives.
                    let soft = RATE / 100;
                    let (mut one, mut two) = (whole[..at].to_vec(), whole[at..].to_vec());
                    let end = one.len();
                    one[end - soft..].iter_mut().enumerate().for_each(|(i, s)| *s *= 1.0 - i as f32 / soft as f32);
                    two[..soft].iter_mut().enumerate().for_each(|(i, s)| *s *= i as f32 / soft as f32);
                    if let Some(held) = std::env::var_os("MECCHA_TURN_HELD").filter(|_| n < 8) {
                        let held = Path::new(&held).join(&name);
                        std::fs::create_dir_all(&held).unwrap();
                        write(&held.join(format!("{}-1.wav", n + 1)), RATE as u32, &one);
                        write(&held.join(format!("{}-2.wav", n + 1)), RATE as u32, &two);
                    }
                    add(1, one);
                }
                None => missed.push(format!("{first} | {second}: {:?}", words.iter().map(|w| w.word.text.as_str()).collect::<String>())),
            }
            add(0, whole);
            add(2, half);
        }
        println!("{name}: {} of {} cut in the middle{}", lines.len() - missed.len(), lines.len(), missed.iter().fold(String::new(), |all, m| all + "\n    not: " + m));
        assert!(missed.len() * 4 < lines.len(), "too few are left to say anything");
    }
    // The same sounds for the model's own front end, to hold this one against.
    let check = std::env::var_os("MECCHA_TURN_CHECK").map(std::path::PathBuf::from);
    let mut checked = String::new();
    let mut table = String::from("| model | voice | said | how many | today waits 0.6 / 1 / 2.2 s | sure over 0.5 | over 0.7 | over 0.9 | sure, typically |\n|---|---|---|---|---|---|---|---|---|\n");
    let mut speed = String::from("| model | features ms, typical / worst | model ms, typical / worst |\n|---|---|---|\n");
    for file in models.lines().filter(|l| !l.trim().is_empty()) {
        let file = Path::new(file.trim());
        let model = file.file_stem().unwrap().to_string_lossy().into_owned();
        let mut judge = Judge::load(file);
        for quiet in [0.25, 0.6] {
            for folder in &folders {
                let name = folder.file_name().unwrap().to_string_lossy().into_owned();
                for (kind, said) in KINDS.iter().enumerate() {
                    let of: Vec<_> = parts.iter().filter(|p| p.0 == name && p.1 == kind).collect();
                    let mut sure: Vec<f32> = Vec::new();
                    for (_, _, text, _, sound) in &of {
                        // A room is never quite silent; nor is this.
                        let mut sound = sound.clone();
                        sound.extend((0..(quiet * RATE as f64) as usize).map(|i| ((i * 7919) % 101) as f32 / 101.0 * 0.0004 - 0.0002));
                        // As a file holds it, for the other front end.
                        sound.iter_mut().for_each(|s| *s = (*s * 32_768.0).round() / 32_768.0);
                        let one = judge.finished(&sound);
                        if let Some(folder) = check.as_ref().filter(|_| quiet == 0.25 && sure.len() < 4) {
                            let file = format!("{name}-{kind}-{}.wav", sure.len());
                            write(&folder.join(&file), RATE as u32, &sound);
                            writeln!(checked, "{model}\t{file}\t{one}").unwrap();
                        }
                        if (one > 0.5) != (kind == 0) {
                            println!("{model}, {name}, {quiet} s, {said}: {one:.2} {text:?}");
                        }
                        sure.push(one);
                    }
                    let over = |limit: f32| sure.iter().filter(|s| **s > limit).count();
                    let waits = |ms: u128| of.iter().filter(|p| p.3 == ms).count();
                    let counts = [over(0.5), over(0.7), over(0.9)];
                    let (all, short, unsure, long) = (of.len(), waits(600), waits(1000), waits(2200));
                    sure.sort_by(f32::total_cmp);
                    writeln!(table, "| {model} | {name}, after {quiet} s | {said} | {all} | {short} / {unsure} / {long} | {} | {} | {} | {:.2} |", counts[0], counts[1], counts[2], sure[all / 2]).unwrap();
                }
            }
        }
        let of = |pick: fn(&(f64, f64)) -> f64| {
            let mut all: Vec<f64> = judge.took.iter().map(pick).collect();
            all.sort_by(f64::total_cmp);
            format!("{:.0} / {:.0}", all[all.len() / 2], all[all.len() - 1])
        };
        writeln!(speed, "| {model} | {} | {} |", of(|t| t.0), of(|t| t.1)).unwrap();
    }
    if let Some(folder) = &check {
        std::fs::write(folder.join("judged.tsv"), checked).unwrap();
    }
    println!("{table}\n{speed}");
    if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        std::fs::write(summary, format!("### Who has finished, {}\n\n{table}\n{speed}", std::env::consts::OS)).unwrap();
    }
}

/// The front end is right only if a known sound gives the known picture: a
/// tone lies in its band, and the loudest is where the sound is, at the end.
#[test]
fn a_tone_lies_in_its_band_at_the_end() {
    let tone: Vec<f32> = (0..RATE).map(|i| (i as f32 * 1000.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.3).collect();
    let out = features(&tone, &filters());
    let at = |band: usize, frame: usize| out[band * FRAMES + frame];
    let loudest = (0..BANDS).max_by(|a, b| at(*a, FRAMES - 50).total_cmp(&at(*b, FRAMES - 50))).unwrap();
    // 1 kHz is mel 15 of 45.2, so the middle of band 25 or 26 of 80.
    assert!((25..=26).contains(&loudest), "{loudest}");
    assert!(at(loudest, FRAMES - 50) - at(loudest, 100) >= 1.9, "{} and {}", at(loudest, FRAMES - 50), at(loudest, 100));
    let top = out.iter().copied().fold(f32::MIN, f32::max);
    assert!(out.iter().all(|v| top - v <= 2.0 + 1e-4));
}
