//! A film of something while a program of the system plays: what it plays is
//! in the film. Only where `MECCHA_EARS_TEST` is set, never on a person's
//! computer.

mod common;

use common::{play, strength, tone, wanted};
use image::{Rgb, RgbImage};
use meccha_watch::record::Recording;
use meccha_watch::stream::{Look, Views};
use std::process::Command;
use std::time::{Duration, Instant};

struct Still;

impl Views for Still {
    fn next(&mut self) -> Look {
        std::thread::sleep(Duration::from_millis(80));
        Look::New(Instant::now(), RgbImage::from_pixel(320, 200, Rgb([40, 90, 160])))
    }
}

#[test]
fn a_film_has_what_programs_play() {
    if !wanted() {
        return;
    }
    let path = std::env::temp_dir().join(format!("meccha-film-{}.mp4", std::process::id()));
    let film = Recording::begin_in((0, 0), &path, Box::new(|| Ok(Box::new(Still) as Box<dyn Views>)), Some(meccha_ears::for_a_film()), None, false).unwrap();
    assert_eq!(film.unheard(), None);
    std::thread::sleep(Duration::from_secs(2));
    // On macOS the first seconds of a program can be zeros.
    let long = if cfg!(target_os = "macos") { 14 } else { 6 };
    let player = play(&tone(700.0, 30.0), "FilmTone");
    std::thread::sleep(Duration::from_secs(long));
    drop(player);
    std::thread::sleep(Duration::from_secs(1));
    let done = film.end().unwrap();
    println!("{done:?}");
    let out = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&path).args(["-map", "0:a", "-ac", "2", "-ar", "48000", "-f", "f32le", "-c:a", "pcm_f32le", "pipe:1"]).output().unwrap();
    let _ = std::fs::remove_file(&path);
    let sound: Vec<f32> = out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let second = meccha_ears::RATE as usize * 2;
    println!("{:.1} s, 700 Hz: {:.0} dB at first, {:.0} dB at its strongest", sound.len() as f64 / second as f64, strength(&sound[..second], 700.0), strength(&sound, 700.0));
    let heard = done.sound.unwrap();
    assert!(heard.seconds > 2.0 && heard.seconds < long as f64 + 1.5, "{heard:?}");
    assert!(strength(&sound[..second], 700.0) < -60.0, "nothing played in the first second");
    assert!(strength(&sound, 700.0) > -30.0);
}
