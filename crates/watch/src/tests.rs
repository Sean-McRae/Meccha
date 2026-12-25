use super::*;
use image::{Rgb, RgbImage, Rgba, RgbaImage};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("meccha-watch-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
    fn put(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        std::fs::write(self.0.join(name), bytes).unwrap();
        self.0.join(name)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A GIF at ten pictures a second.
fn gif(frames: usize, draw: impl Fn(usize) -> RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    let mut to = image::codecs::gif::GifEncoder::new(&mut out);
    for i in 0..frames {
        to.encode_frame(image::Frame::from_parts(draw(i), 0, 0, image::Delay::from_numer_denom_ms(100, 1))).unwrap();
    }
    drop(to);
    out
}

/// A red square on a dark floor, its left edge at `x`.
fn square(x: u32) -> RgbaImage {
    RgbaImage::from_fn(160, 90, |px, py| if (x..x + 20).contains(&px) && (40..60).contains(&py) { Rgba([220, 40, 40, 255]) } else { Rgba([30, 30, 60, 255]) })
}

/// Goes right 10 pixels a picture, rests, and then there is only white.
fn walk(i: usize) -> RgbaImage {
    match i {
        0..=9 => square(10 + 10 * i as u32),
        10..=19 => square(100),
        _ => RgbaImage::from_pixel(160, 90, Rgba([255; 4])),
    }
}

const RATE: usize = 44_100;

fn wav(samples: &[f32]) -> Vec<u8> {
    let data: Vec<u8> = samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes()).collect();
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend((RATE as u32).to_le_bytes());
    out.extend((RATE as u32 * 2).to_le_bytes());
    out.extend(b"\x02\0\x10\0data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

/// Plucked notes at these times.
fn plucks(times: &[f64], seconds: f64, hz: f32) -> Vec<f32> {
    let mut out = vec![0.0f32; (seconds * RATE as f64) as usize];
    for t in times {
        for (i, s) in out.iter_mut().skip((t * RATE as f64) as usize).take(RATE / 5).enumerate() {
            let t = i as f32 / RATE as f32;
            *s += 0.5 * (-t * 25.0).exp() * (std::f32::consts::TAU * hz * t).sin();
        }
    }
    out
}

fn ear(samples: &[f32]) -> Heard {
    let mut ear = sound::Ear::new(RATE as u32, 1, samples.len() as f64 / RATE as f64);
    samples.chunks(1_000).for_each(|c| ear.hear(c));
    ear.finish().unwrap()
}

fn sheet_of(report: &Report) -> RgbImage {
    image::load_from_memory(report.picture.as_ref().unwrap()).unwrap().to_rgb8()
}

#[test]
fn an_animation_is_told_in_places_and_times() {
    let d = Dir::new("walk");
    let path = d.put("walk.gif", gif(25, walk));
    let r = watch(&path, &Options::default()).unwrap();
    for part in ["2.50 s, 160x90, 10 pictures a second", "new scenes at 2.00 s", "Nothing moves: 0.90–2.00 s, 2.00–2.50 s", "Blank: 2.00–2.50 s (white)", "1  0.00 s; thing at 20,50 (20x20)", "right; thing at 110,50 (20x20)"] {
        assert!(r.text.contains(part), "{part}\n{}", r.text);
    }
    let sheet = sheet_of(&r);
    assert!(sheet.width() <= 1_500 && sheet.width() > 600, "{:?}", sheet.dimensions());
    // At a steady rate, one part, one place: each frame is the right one.
    let part = watch(&path, &Options { start: Some(0.2), end: Some(0.6), fps: Some(10.0), crop: Some([30, 40, 40, 20]), ..Default::default() }).unwrap();
    assert!(part.text.contains("cropped to 40x20 at 30,40") && part.text.contains("4  0.50 s") && !part.text.contains("5  0.60 s"), "{}", part.text);
    let full = watch(&path, &Options { fps: Some(10.0), size: Some(800), ..Default::default() }).unwrap();
    assert!(full.text.contains("call again with start=0."), "{}", full.text);
}

#[test]
fn a_ball_that_bounces_is_followed_and_its_bounces_counted() {
    let d = Dir::new("bounce");
    let path = d.put("ball.gif", gif(60, |i| {
        let phase = (i % 10) as f32 / 10.0;
        let y = 70.0 - 240.0 * phase * (1.0 - phase);
        RgbaImage::from_fn(120, 90, |px, py| if (px as f32 - 60.0).hypot(py as f32 - y) < 9.0 { Rgba([250, 200, 40, 255]) } else { Rgba([20, 60, 40, 255]) })
    }));
    let r = watch(&path, &Options::default()).unwrap();
    assert!(r.text.contains("6 times, about every 1.00 s") || r.text.contains("5 times, about every 1.00 s"), "{}", r.text);
    assert!(r.text.contains("1.00 s lowest (60,70)") && r.text.contains("1.50 s highest (60,10)"), "{}", r.text);
}

#[test]
fn sound_is_timed_measured_and_drawn() {
    // The reference signal of the loudness standard: -3.01 at full level.
    let sine: Vec<f32> = (0..RATE * 3).map(|i| (std::f32::consts::TAU * 997.0 * i as f32 / RATE as f32).sin()).collect();
    let heard = ear(&sine);
    assert!((heard.lufs.unwrap() + 3.01).abs() < 0.05 && heard.clipped.is_empty(), "{:?}", heard.lufs);
    let hot: Vec<f32> = sine.iter().map(|s| s * 2.0).collect();
    assert!(ear(&hot).clipped.len() > 100);

    let beats: Vec<f64> = (0..16).map(|i| 0.25 + i as f64 * 0.5).collect();
    let heard = ear(&plucks(&beats, 9.5, 440.0));
    assert_eq!(heard.hits.len(), 16, "{:?}", heard.hits);
    for (hit, beat) in heard.hits.iter().zip(&beats) {
        assert!((hit.at - beat).abs() < 0.008 && (hit.hz - 440.0).abs() < 6.0, "{hit:?} {beat}");
    }
    assert!((heard.tempo.unwrap().0 - 120.0).abs() < 1.0, "{:?}", heard.tempo);

    let d = Dir::new("sound");
    let r = watch(&d.put("beat.wav", wav(&plucks(&beats, 9.5, 440.0))), &Options { start: Some(4.0), ..Default::default() }).unwrap();
    assert!(r.text.contains("120 a minute, steady") && r.text.contains("4.25 (") && r.text.contains("Hz A4") && r.text.contains("–9.50 s."), "{}", r.text);
    assert_eq!(sheet_of(&r).width(), 1_500);
    let none = watch(&d.put("none.wav", wav(&vec![0.0; RATE])), &Options::default()).unwrap();
    assert!(none.text.contains("silent throughout") && none.picture.is_none(), "{}", none.text);
}

#[test]
fn two_files_are_lined_up_and_their_differences_ranked() {
    let d = Dir::new("two");
    let a = d.put("a.gif", gif(25, walk));
    let same = compare(&a, &d.put("copy.gif", gif(25, walk)), &Options::default()).unwrap();
    assert!(same.same && same.likeness == 1.0, "{}", same.text);
    // A green square nobody asked for, for half a second, lower right.
    let b = d.put("b.gif", gif(25, |i| {
        let mut p = walk(i);
        if (12..17).contains(&i) {
            (0..400).for_each(|k| p.put_pixel(130 + k % 20, 65 + k / 20, Rgba([60, 220, 60, 255])));
        }
        p
    }));
    let r = compare(&a, &b, &Options::default()).unwrap();
    let first = r.text.lines().find(|l| l.starts_with("1. ")).unwrap();
    assert!(!r.same && r.text.contains("Picture, 1.20–1.70 s") && r.text.contains("lower right, 20x20 at 130,65"), "{first}\n{}", r.text);
    assert!(sheet_of(&r).pixels().any(|p| *p == Rgb([255, 60, 60])), "a red box marks the place");

    let times = [0.3, 0.8, 1.1, 1.9, 2.2, 3.4];
    let x = d.put("x.wav", wav(&plucks(&times, 4.5, 600.0)));
    let late: Vec<f64> = times.iter().filter(|t| **t != 1.9).map(|t| t + 0.4).collect();
    let quiet: Vec<f32> = plucks(&late, 4.5, 600.0).iter().map(|s| s * 0.4).collect();
    let r = compare(&x, &d.put("y.wav", wav(&quiet)), &Options::default()).unwrap();
    for part in ["runs 0.40 s later", " dB too quiet)", "missing at 1.90 s, extra at none"] {
        assert!(r.text.contains(part), "{part}\n{}", r.text);
    }
    assert!(!r.text.contains("Rhythm"), "{}", r.text);
    // A steady beat fits one beat off nearly as well; the true shift is told.
    let beat = |from: f64| plucks(&(0..18).map(|i| from + i as f64 * 0.5).collect::<Vec<_>>(), 9.5, 300.0);
    let r = compare(&d.put("p.wav", wav(&beat(0.2))), &d.put("q.wav", wav(&beat(0.54))), &Options::default()).unwrap();
    assert!(r.text.contains("runs 0.34 s later"), "{}", r.text);
    // However large the frames are asked for, a reader can take the sheet.
    let large = sheet_of(&compare(&a, &b, &Options { size: Some(5_000), ..Default::default() }).unwrap());
    assert!(large.width().max(large.height()) <= 2_048, "{:?}", large.dimensions());
    assert!(compare(&a, &x, &Options::default()).unwrap_err().contains("only sound"));
}

#[test]
fn what_cannot_be_read_says_what_to_do() {
    let d = Dir::new("errors");
    let walk = d.put("walk.gif", gif(5, walk));
    let mut png = std::io::Cursor::new(Vec::new());
    square(3).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let fail = |path: &Path, options: Options| watch(path, &options).unwrap_err();
    assert!(fail(&d.0.join("gone.mp4"), Options::default()).contains("Cannot open"));
    assert!(fail(&d.0, Options::default()).contains("not a file"));
    assert!(fail(&d.put("empty.mp4", ""), Options::default()).contains("empty"));
    assert!(fail(&d.put("still.png", png.into_inner()), Options::default()).contains("still picture"));
    assert!(fail(&walk, Options { start: Some(9.0), ..Default::default() }).contains("only 0.50 s long"));
    assert!(fail(&walk, Options { start: Some(0.3), end: Some(0.1), ..Default::default() }).contains("must come after start"));
    assert!(fail(&walk, Options { crop: Some([500, 0, 5, 5]), ..Default::default() }).contains("which is 160x90"));
    assert!(fail(&walk, Options { fps: Some(0.0), ..Default::default() }).contains("more than 0"));
    let stop = Some(Arc::new(AtomicBool::new(true)));
    assert_eq!(fail(&walk, Options { stop, ..Default::default() }), "Stopped.");
    let missing = source::run("meccha-no-such-program", &[], Duration::from_secs(1), &None, 1, &mut |_| true);
    assert!(missing.map_err(String::from).unwrap_err().contains("sudo apt install ffmpeg"));
    // Damaged bytes end in words, never in a panic.
    let mut bytes = std::fs::read(&walk).unwrap();
    let half = bytes.len() / 2;
    bytes[half..].iter_mut().enumerate().for_each(|(i, b)| *b = (i * 31) as u8);
    let _ = watch(&d.put("bad.gif", &bytes), &Options::default());
}

fn ffmpeg(args: &[&str]) -> bool {
    Command::new("ffmpeg").args(["-nostdin", "-y", "-v", "error"]).args(args).status().is_ok_and(|s| s.success())
}

#[test]
fn a_video_shows_the_picture_of_each_time_and_opens_nothing_else() {
    let d = Dir::new("video");
    let file = d.0.join("-odd name%03d.mkv");
    // Each of 50 pictures is grey, by its number; a tone starts at one second.
    let made = ffmpeg(&["-f", "lavfi", "-i", "color=black:s=64x48:r=25:d=2,format=gray,geq=lum='N*5'", "-f", "lavfi", "-i", "aevalsrc='if(gte(t,1),0.3*sin(2*PI*500*t),0)':d=2:s=48000", "-c:v", "ffv1", "-c:a", "pcm_s16le", &format!("file:{}", file.display())]);
    if !made {
        eprintln!("no ffmpeg here: skipped");
        return;
    }
    let options = Options { start: Some(0.4), end: Some(1.6), ..Default::default() };
    let source = Source::open(&file, &options, None).unwrap();
    let film = source.film().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(film.gray.len(), 30);
    for (i, g) in film.gray.iter().enumerate() {
        assert!(g[0].abs_diff(((10 + i) * 5) as u8) <= 2, "picture {i} shows {}", g[0]);
    }
    let shown = source.stills(&[0.4, 0.8, 0.99, 1.56], (64, 48)).unwrap();
    for (image, number) in shown.iter().zip([10, 20, 24, 39]) {
        let got = image.as_ref().unwrap().get_pixel(5, 5)[0];
        assert!(got.abs_diff(number * 5) <= 2, "{got} is not picture {number}");
    }
    let r = watch(&file, &options).unwrap();
    assert!(r.text.contains("Sounds that start: 1") && r.text.contains("1.00 ("), "{}", r.text);
    // One that never ends is ended, by the clock or from outside.
    let endless: Vec<std::ffi::OsString> = ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=64x48", "-f", "rawvideo", "pipe:1"].iter().map(Into::into).collect();
    let begun = Instant::now();
    assert!(matches!(source::run("ffmpeg", &endless, Duration::from_millis(300), &None, 9_216, &mut |_| true), Err(source::Fail::Late)));
    let stop = Some(Arc::new(AtomicBool::new(true)));
    assert_eq!(source::run("ffmpeg", &endless, Duration::from_secs(60), &stop, 9_216, &mut |_| true).map_err(String::from).unwrap_err(), "Stopped.");
    assert!(begun.elapsed() < Duration::from_secs(10));
    // Lists that name other files, under a harmless name.
    let list = d.put("list.mp4", format!("ffconcat version 1.0\nfile '{}'\n", file.display()));
    let play = d.put("play.mp4", format!("#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\nfile:{}\n#EXT-X-ENDLIST\n", file.display()));
    for path in [list, play] {
        let e = watch(&path, &Options::default()).unwrap_err();
        assert!(e.contains("no video or sound that can be read"), "{e}");
    }
}

#[test]
fn steady_noise_starts_nothing_and_has_no_beat() {
    let mut seed = 7u32;
    let noise: Vec<f32> = (0..RATE * 6).map(|_| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1 << 24) as f32 * 0.4 - 0.2
    }).collect();
    let heard = ear(&noise);
    assert!(heard.hits.len() <= 2 && heard.tempo.is_none(), "{:?}", heard.hits);
}
