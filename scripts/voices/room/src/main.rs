//! Someone speaks to Meccha while the loudspeaker plays: Meccha's own voice,
//! or a film. A made-up room gives what the microphone hears, and what is
//! left of it after the echo was taken out goes to Meccha's own ears.
//! Prints how often the loudspeaker was taken for the person, and how many of
//! the person's words were wrong. Opens no microphone and plays nothing.
//!
//! `room-trial FOLDER` with the sounds make.py made.

use meccha_voice::live::{Dictation, Upto, SPEECH};
use meccha_voice::talk::hears::{self, Heard};
use meccha_voice::vad::FRAME;
use meccha_voice::{sound::Resampler, DownloadEvent, Readiness, Scribe, Voice};
use sonora::config::{EchoCanceller, NoiseSuppression, NoiseSuppressionLevel};
use sonora::{AudioProcessing, Config, StreamConfig};
use std::path::Path;
use std::time::Instant;

const RATE: usize = 16_000;

/// A small stream of chance, the same each time.
struct Chance(u64);

impl Chance {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
    }
}

fn read(file: &Path) -> Vec<f32> {
    let bytes = std::fs::read(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let sound: Vec<f32> = bytes[44..].chunks_exact(2).map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0).collect();
    let mut resampler = Resampler::between(rate, RATE as u32);
    let mut out = resampler.push(&sound);
    out.extend(resampler.finish());
    out
}

/// How loud the speech in it is, without its pauses.
fn loudness(sound: &[f32]) -> f32 {
    let mut parts: Vec<f32> = sound.chunks_exact(RATE / 50).map(|p| p.iter().map(|s| s * s).sum::<f32>() / p.len() as f32).collect();
    parts.sort_by(f32::total_cmp);
    let loud = &parts[parts.len() / 2..];
    (loud.iter().sum::<f32>() / loud.len().max(1) as f32).sqrt()
}

fn at(sound: &[f32], loud: f32) -> Vec<f32> {
    let by = loud / loudness(sound).max(1e-6);
    sound.iter().map(|s| s * by).collect()
}

/// A room between two places in it: the direct way, a few walls, and the
/// sound that dies away.
fn room(sound: &[f32], delay_ms: f32, dies: f32, far: f32, chance: &mut Chance) -> Vec<f32> {
    let long = (dies * RATE as f32) as usize;
    let mut answer = vec![0.0f32; long.max(1)];
    answer[0] = 1.0;
    let mut tail = 0.0;
    for (n, a) in answer.iter_mut().enumerate().skip(RATE / 400) {
        // 60 dB less after `dies` seconds.
        *a = chance.next() * 10f32.powf(-3.0 * n as f32 / long as f32);
        tail += *a * *a;
    }
    let by = far / tail.sqrt().max(1e-6);
    answer.iter_mut().skip(RATE / 400).for_each(|a| *a *= by);
    let delay = (delay_ms / 1000.0 * RATE as f32) as usize;
    let mut out = vec![0.0f32; sound.len() + delay + long];
    for (n, s) in sound.iter().enumerate().filter(|(_, s)| s.abs() > 1e-5) {
        for (o, a) in out[n + delay..].iter_mut().zip(&answer) {
            *o += s * a;
        }
    }
    out
}

/// As a small loudspeaker gives it: no deep sound, and loud parts bent.
fn loudspeaker(sound: &[f32], bends: f32) -> Vec<f32> {
    let (mut before, mut deep) = (0.0, 0.0);
    sound
        .iter()
        .map(|s| {
            deep = 0.93 * (deep + s - before);
            before = *s;
            if bends > 0.0 { (deep * bends).tanh() / bends } else { deep }
        })
        .collect()
}

/// The other clock runs faster by so many millionths.
fn drifts(sound: &[f32], millionths: f64) -> Vec<f32> {
    (0..sound.len())
        .map(|n| {
            let at = n as f64 * (1.0 + millionths / 1e6);
            let (i, t) = (at as usize, at.fract() as f32);
            let s = |k: isize| sound.get((i as isize + k).max(0) as usize).copied().unwrap_or(0.0);
            let (a, b, c, d) = (s(-1), s(0), s(1), s(2));
            b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)))
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Nothing,
    Echo,
    EchoAndNoise,
}

/// What is left of the microphone's sound, and the time it took for each
/// second of it, in ms.
fn cleaned(mic: &[f32], played: &[f32], way: Way) -> (Vec<f32>, f64) {
    if way == Way::Nothing {
        return (mic.to_vec(), 0.0);
    }
    let one = StreamConfig::new(RATE as u32, 1);
    let config = Config {
        echo_canceller: Some(EchoCanceller::default()),
        noise_suppression: (way == Way::EchoAndNoise).then(|| NoiseSuppression { level: NoiseSuppressionLevel::Moderate, ..Default::default() }),
        ..Default::default()
    };
    let mut apm = AudioProcessing::builder().config(config).capture_config(one).render_config(one).build();
    let part = RATE / 100;
    let (began, mut out) = (Instant::now(), Vec::with_capacity(mic.len()));
    let (mut gone, mut left) = (vec![0.0f32; part], vec![0.0f32; part]);
    for (n, mic) in mic.chunks_exact(part).enumerate() {
        let quiet = vec![0.0f32; part];
        let played = played.get(n * part..(n + 1) * part).unwrap_or(&quiet);
        apm.process_render_f32(&[played], &mut [&mut gone]).unwrap();
        apm.process_capture_f32(&[mic], &mut [&mut left]).unwrap();
        out.extend_from_slice(&left);
    }
    let took = began.elapsed().as_secs_f64() * 1000.0 / (mic.len() as f64 / RATE as f64);
    (out, took)
}

/// What Meccha hears in it: each thing said to its end, as voice mode takes it.
fn hears(voice: &Voice, sound: &[f32]) -> Vec<String> {
    let Ok(Scribe { mut detector, listener }) = voice.scribe(Some("en".into())) else { panic!("no speech model") };
    let mut dictation = Dictation::new(listener);
    let (mut said, mut quiet, mut spoke) = (Vec::new(), 0, false);
    for frame in sound.chunks_exact(FRAME) {
        let speech = detector(frame) > SPEECH;
        dictation.add(frame, &[speech]);
        (quiet, spoke) = if speech { (0, true) } else { (quiet + 1, spoke) };
        dictation.work().unwrap();
        let pause = meccha_voice::talk::turn::pause(&dictation.shown().text()).as_secs_f64();
        if spoke && (quiet * FRAME) as f64 / RATE as f64 >= pause {
            let words = dictation.take(Upto::End).unwrap();
            said.push(words.iter().map(|w| w.word.text.as_str()).collect::<String>().trim().to_string());
            spoke = false;
        }
    }
    said.retain(|s| !s.is_empty());
    said
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// Words of the person's that are wrong or missing, and words too many.
fn wrong(said: &str, heard: &str) -> (usize, usize) {
    let (said, heard) = (words(said), words(heard));
    // For each: (cost, wrong or missing, too many).
    let mut row: Vec<(usize, usize, usize)> = (0..=heard.len()).map(|n| (n, 0, n)).collect();
    for word in &said {
        let mut before = row[0];
        row[0] = (row[0].0 + 1, row[0].1 + 1, 0);
        for (n, other) in heard.iter().enumerate() {
            let bad = usize::from(word != other);
            let change = (before.0 + bad, before.1 + bad, before.2);
            let missing = (row[n + 1].0 + 1, row[n + 1].1 + 1, row[n + 1].2);
            let more = (row[n].0 + 1, row[n].1, row[n].2 + 1);
            before = row[n + 1];
            row[n + 1] = change.min(missing).min(more);
        }
    }
    let last = row[heard.len()];
    (last.1, last.2)
}

struct Scene {
    name: &'static str,
    /// The loudspeaker at the microphone, against the person, in dB.
    echo: f32,
    delay: f32,
    dies: f32,
    bends: f32,
    drift: f64,
}

const SCENES: [Scene; 4] = [
    Scene { name: "laptop, quiet", echo: -10.0, delay: 40.0, dies: 0.25, bends: 0.0, drift: 0.0 },
    Scene { name: "room, as loud as the person", echo: 0.0, delay: 90.0, dies: 0.4, bends: 1.0, drift: 20.0 },
    Scene { name: "room, louder than the person", echo: 8.0, delay: 90.0, dies: 0.5, bends: 3.0, drift: 20.0 },
    Scene { name: "wireless loudspeaker", echo: 0.0, delay: 230.0, dies: 0.4, bends: 1.0, drift: 80.0 },
];

#[tokio::main]
async fn main() {
    let folder = std::env::args().nth(1).expect("the folder with the sounds");
    let folder = Path::new(&folder);
    let voice = Voice::new();
    if voice.readiness() != Readiness::Ready {
        let (mut download, mut last) = (voice.download(), None);
        while let Some(event) = download.next().await {
            last = Some(event);
        }
        assert_eq!(last, Some(DownloadEvent::Done));
    }
    let texts: serde_json::Value = serde_json::from_str(include_str!("../texts.json")).unwrap();
    let of = |what: &str| texts[what].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_string()).collect::<Vec<_>>();
    let person = of("person");
    let own_text = of("own").join(" ");
    let sentences: Vec<Vec<f32>> = (0..person.len()).map(|n| read(&folder.join(format!("person-{n}.wav")))).collect();
    let loud = 0.05;
    let mut chance = Chance(42);
    // The person, from the first second, with a breath between sentences.
    let mut near = vec![0.0f32; RATE * 4];
    for sentence in &sentences {
        near.extend(at(sentence, loud));
        near.extend(vec![0.0; RATE * 5 / 2]);
    }
    let near = room(&near, 0.0, 0.3, 0.5, &mut chance);
    let noise = |sound: &mut Vec<f32>, chance: &mut Chance| sound.iter_mut().for_each(|s| *s += chance.next() * 0.0008);
    let mut alone = near.clone();
    noise(&mut alone, &mut chance);
    let spoken = person.join(" ");
    let total = words(&spoken).len();
    let heard = hears(&voice, &alone);
    let (bad, more) = wrong(&spoken, &heard.join(" "));
    println!("Nobody else plays: {bad} of {total} words wrong or missing, {more} too many, in {} messages\n", heard.len());

    println!("| the loudspeaker plays | where | taken out | taken for a person, while nobody speaks | the person's words wrong or missing, of {total} | words too many | ms for a second of sound |");
    println!("|---|---|---|---|---|---|---|");
    for plays in ["own", "film"] {
        let sound = read(&folder.join(format!("{plays}.wav")));
        let own = if plays == "own" { own_text.as_str() } else { "" };
        for scene in &SCENES {
            let played: Vec<f32> = at(&sound, 0.1).iter().cycle().take(near.len()).copied().collect();
            let echo = room(&drifts(&loudspeaker(&played, scene.bends * 3.0), scene.drift), scene.delay, scene.dies, 0.6, &mut chance);
            let echo = at(&echo, loud * 10f32.powf(scene.echo / 20.0));
            let mut only: Vec<f32> = echo[..near.len().min(echo.len())].to_vec();
            noise(&mut only, &mut chance);
            let both: Vec<f32> = only.iter().zip(&near).map(|(a, b)| a + b).collect();
            for (way, name) in [(Way::Nothing, "nothing"), (Way::Echo, "echo"), (Way::EchoAndNoise, "echo and noise")] {
                let (left, took) = cleaned(&only, &played, way);
                let false_ones: Vec<String> = hears(&voice, &left).into_iter().filter(|h| matches!(hears::heard(h, own, !own.is_empty()), Heard::Words(_) | Heard::Stop | Heard::Quiet)).collect();
                let (left, _) = cleaned(&both, &played, way);
                let theirs: Vec<String> = hears(&voice, &left)
                    .into_iter()
                    .filter_map(|h| match hears::heard(&h, own, !own.is_empty()) {
                        Heard::Words(words) => Some(words),
                        Heard::Stop | Heard::Quiet => Some(h),
                        _ => None,
                    })
                    .collect();
                let (bad, more) = wrong(&spoken, &theirs.join(" "));
                println!("| {plays} | {} | {name} | {} | {bad} | {more} | {took:.1} |", scene.name, false_ones.len());
                eprintln!("{plays}, {}, {name}\n  alone: {false_ones:?}\n  both: {theirs:?}", scene.name);
            }
        }
    }
}
