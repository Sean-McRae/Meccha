//! What the tests with real sound share: a player, tones, and ears for them.
#![allow(dead_code)]

use meccha_ears::{Listening, Played, Step, What, RATE};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn wanted() -> bool {
    let yes = std::env::var_os("MECCHA_EARS_TEST").is_some();
    if !yes {
        println!("not run: MECCHA_EARS_TEST is not set");
    }
    yes
}

/// Kills what it holds.
pub struct Player(pub Child);

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Player {
    pub fn pid(&self) -> u32 {
        self.0.id()
    }
}

/// A program of the system that plays a file, under a name where it can.
pub fn play(file: &Path, name: &str) -> Player {
    let mut c = if cfg!(target_os = "linux") {
        let mut c = Command::new("paplay");
        c.arg(format!("--client-name={name}")).arg(file);
        c
    } else if cfg!(target_os = "macos") {
        // A program of its own name, so that it can be told apart by it.
        let own = std::env::temp_dir().join(name);
        if !own.exists() {
            std::fs::copy("/usr/bin/afplay", &own).unwrap();
            // macOS starts no copy of its own programs under Apple's name.
            assert!(Command::new("codesign").args(["--force", "--sign", "-"]).arg(&own).status().unwrap().success());
        }
        let mut c = Command::new(own);
        c.arg(file);
        c
    } else {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", &format!("(New-Object Media.SoundPlayer '{}').PlaySync()", file.display())]);
        c
    };
    Player(c.stdin(Stdio::null()).stdout(Stdio::null()).spawn().expect("the player starts"))
}

pub fn wav(name: &str, samples: impl Iterator<Item = f32>) -> PathBuf {
    let path = std::env::temp_dir().join(format!("meccha-ears-{}-{name}.wav", std::process::id()));
    let mut file = meccha_ears::keep::Wav::create(&path).unwrap();
    file.add(&samples.flat_map(|s| [s, s]).collect::<Vec<_>>()).unwrap();
    path
}

pub fn tone(hz: f32, seconds: f32) -> PathBuf {
    wav(&format!("{hz}-{seconds}"), (0..(RATE as f32 * seconds) as usize).map(move |i| (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 0.3))
}

/// How strong one pitch is in each tenth of a second, in dB below full, the
/// weakest first.
pub fn strengths(sound: &[f32], hz: f32) -> Vec<f32> {
    let turn = hz * std::f32::consts::TAU / RATE as f32;
    let left: Vec<f32> = sound.chunks_exact(2).map(|f| f[0]).collect();
    let mut all: Vec<f32> = left
        .chunks_exact(RATE as usize / 10)
        .map(|part| {
            // Faded in and out, or a loud pitch would seem to hold others.
            let fade = |i: usize| 1.0 - (i as f32 * std::f32::consts::TAU / part.len() as f32).cos();
            let (re, im) = part.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, s)| (re + s * fade(i) * (i as f32 * turn).cos(), im + s * fade(i) * (i as f32 * turn).sin()));
            20.0 * (2.0 * (re * re + im * im).sqrt() / part.len() as f32).max(1e-6).log10()
        })
        .collect();
    all.sort_by(f32::total_cmp);
    all
}

/// At its strongest.
pub fn strength(sound: &[f32], hz: f32) -> f32 {
    strengths(sound, hz).last().copied().unwrap_or(-120.0)
}

/// Most of the time: a sound that begins holds every pitch for a moment.
pub fn steady(sound: &[f32], hz: f32) -> f32 {
    let all = strengths(sound, hz);
    all.get(all.len() / 2).copied().unwrap_or(-120.0)
}

/// Whether a tone that plays goes on evenly: its phase from each tenth of a
/// second to the next tells how many samples are missing or too many.
pub fn slips(sound: &[f32], hz: f32) -> String {
    let turn = hz as f64 * std::f64::consts::TAU / RATE as f64;
    let phases: Vec<f64> = sound
        .chunks_exact(2 * RATE as usize / 10)
        .enumerate()
        .map(|(n, part)| {
            let at = n * part.len() / 2;
            let (re, im) = part.chunks_exact(2).enumerate().fold((0.0, 0.0), |(re, im), (i, s)| (re + s[0] as f64 * ((at + i) as f64 * turn).cos(), im - s[0] as f64 * ((at + i) as f64 * turn).sin()));
            if (re * re + im * im).sqrt() / (part.len() as f64) < 0.01 { f64::NAN } else { im.atan2(re) }
        })
        .collect();
    let wrapped = |d: f64| (d + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
    let all: Vec<f64> = phases.windows(2).map(|p| wrapped(p[1] - p[0]) / turn).filter(|s| s.is_finite()).collect();
    let uneven = all.iter().filter(|s| s.abs() > 0.2).count();
    format!("{uneven} of {} tenths of a second go on unevenly, at most by {:.1} samples", all.len(), all.iter().fold(0.0f64, |m, s| m.max(s.abs())))
}

/// Keeps the sound of a test that is about to fail: GitHub's machine hands
/// out what lies there.
pub fn red(name: &str, sound: &[f32]) -> PathBuf {
    let path = std::env::var_os("RUNNER_TEMP").map_or_else(std::env::temp_dir, PathBuf::from).join(format!("ears-red-{name}.wav"));
    let mut file = meccha_ears::keep::Wav::create(&path).unwrap();
    file.add(sound).unwrap();
    path
}

pub fn hear(source: &mut dyn Played, seconds: f64) -> Vec<f32> {
    let (mut all, until) = (Vec::new(), Instant::now() + Duration::from_secs_f64(seconds));
    while Instant::now() < until {
        all.extend(source.read().unwrap());
    }
    all
}

/// What happened, and how long after the sound of it that was known, in ms:
/// up to where the sound was taken in, and the work since then.
pub type Known = Arc<Mutex<Vec<(What, f64)>>>;

pub fn follow(ears: &Listening) -> Known {
    let known = Known::default();
    let to = known.clone();
    ears.follow(Some(Arc::new(move |step: &Step| {
        let late = |at: f64| (step.at - at + step.taken.elapsed().as_secs_f64()) * 1000.0;
        to.lock().unwrap().extend(step.moments.iter().map(|m| (m.what.clone(), late(m.at))));
    })));
    known
}

/// Says how fast each kind was known, and gives the typical time of a start.
pub fn how_fast(known: &Known) -> f64 {
    let known = known.lock().unwrap();
    let one = |name: &str, is: &dyn Fn(&What) -> bool| {
        let mut all: Vec<f64> = known.iter().filter(|k| is(&k.0)).map(|k| k.1).collect();
        all.sort_by(f64::total_cmp);
        let (typical, worst) = (all.get(all.len() / 2).copied().unwrap_or(f64::NAN), all.last().copied().unwrap_or(f64::NAN));
        println!("{name}: {} times, known after {typical:.0} ms, at worst {worst:.0} ms", all.len());
        typical
    };
    one("a tone", &|w| matches!(w, What::Tone { .. }));
    one("the same again", &|w| matches!(w, What::Again { .. }));
    one("a stop", &|w| matches!(w, What::Stops { .. }));
    one("a start", &|w| matches!(w, What::Starts { .. }))
}
