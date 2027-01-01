//! Eyes for motion, and ears, for models that take only still pictures or
//! only text.
//!
//! [`watch`] tells what happens in a video, an animation or a sound: measured
//! facts first, as plain text, and one picture with numbered, timed frames
//! and the sound drawn on the same clock. [`compare`] holds a second file
//! against the first and lists what differs, biggest first. The measures say
//! where to look; a closer look is the same call with `start`, `end`, `fps`
//! and `crop`.

mod against;
pub mod along;
pub mod camera;
mod live;
pub mod moments;
pub mod record;
mod sheet;
mod sight;
mod sound;
mod trace;
mod source;
pub mod stream;

use sheet::{Cell, Strip};
use sight::Seen;
use sound::Heard;
use source::Source;
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

pub use against::compare;

/// Frames on a sheet when nobody says how many.
const FRAMES: usize = 20;

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Seconds from the beginning of the file.
    pub start: Option<f64>,
    pub end: Option<f64>,
    /// Where the second file starts, if not at `start`.
    pub other_start: Option<f64>,
    /// Frames shown for each second; without it, about 20 where most happens.
    pub fps: Option<f64>,
    /// x, y, width, height in pixels of the picture as shown.
    pub crop: Option<[u32; 4]>,
    /// Width of each frame on the sheet.
    pub size: Option<u32>,
    /// Set it to true from outside to stop the work.
    pub stop: Option<Arc<AtomicBool>>,
}

pub use live::{Hearing, Sounds};
pub use sound::note;
pub use trace::{changed, Trace};

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub text: String,
    /// A PNG, at most about 1,800 pixels wide and 3.5 MB.
    pub picture: Option<Vec<u8>>,
    /// Two files: no measure tells them apart.
    pub same: bool,
    /// Two files: 0 to 1.
    pub likeness: f64,
    /// One file: its sound, to tell the next time what changed.
    pub sound: Option<Trace>,
}

/// What was taken in from one file.
pub(crate) struct Taken {
    pub source: Source,
    pub seen: Option<Seen>,
    pub heard: Option<Heard>,
}

fn take(path: &Path, options: &Options, like: Option<(u32, u32)>) -> Result<Taken, String> {
    if options.fps.is_some_and(|f| !f.is_finite() || f <= 0.0) {
        return Err("fps must be more than 0: frames to show for each second.".into());
    }
    let mut source = Source::open(path, options, like)?;
    let (film, heard) = std::thread::scope(|s| {
        let film = source.sight.is_some().then(|| s.spawn(|| source.film().map(sight::see)));
        let heard = source.sound.is_some().then(|| source.listen());
        (film.map(|f| f.join().unwrap_or_else(|_| Err("Measuring the pictures failed.".into()))), heard)
    });
    // One half that cannot be read does not hide the other.
    let mut why = Vec::new();
    let mut half = |r: Option<Result<(), String>>, name: &str| if let Some(Err(e)) = r { why.push(format!("{name}: {e}")) };
    half(film.as_ref().map(|r| r.as_ref().map(|_| ()).map_err(Clone::clone)), "The picture was not read");
    half(heard.as_ref().map(|r| r.as_ref().map(|_| ()).map_err(Clone::clone)), "The sound was not read");
    let (seen, heard) = (film.and_then(Result::ok), heard.and_then(Result::ok));
    if (seen.is_none() && heard.is_none()) || why.iter().any(|w| w.ends_with("Stopped.")) {
        return Err(if why.iter().any(|w| w.ends_with("Stopped.")) { "Stopped.".into() } else { why.join("\n") });
    }
    source.notes.extend(why);
    if let (Some(seen), Some(sight)) = (&seen, &source.sight) {
        let (film, step) = (&seen.film, 1.0 / sight.fps);
        let last = film.at[film.at.len() - 1];
        if film.every && !film.sparse && source.to - last > (3.0 * step).max(0.5) && sight.codec != "gif" && sight.codec != "webp" && sight.codec != "apng" {
            source.notes.push(format!("The picture ends at {:.2} s, before the end of this part.", last + step));
        }
    }
    Ok(Taken { source, seen, heard })
}

impl Taken {
    /// One line: what kind of file, how long, how large.
    fn about(&self) -> String {
        let s = &self.source;
        let mut out = format!("{:.2} s", s.seconds);
        if let Some(v) = &s.sight {
            out += &format!(", {}x{}, {} pictures a second{} ({})", v.w, v.h, trim(v.fps), if v.mean < v.fps * 0.97 { format!(" at most, {} on average", trim(v.mean)) } else { String::new() }, v.codec);
        }
        match &s.sound {
            Some(v) => out += &format!(", sound {} Hz, {} ({})", v.rate, match v.channels { 1 => "mono".into(), 2 => "stereo".into(), n => format!("{n} channels") }, v.codec),
            None => out += ", no sound track",
        }
        if (s.to - s.from) < s.seconds - 0.005 {
            out += &format!("; this looks at {:.2}–{:.2} s", s.from, s.to);
        }
        if s.sight.as_ref().is_some_and(|v| s.area != [0, 0, v.w, v.h]) {
            out += &format!("; cropped to {}x{} at {},{}", s.area[2], s.area[3], s.area[0], s.area[1]);
        }
        s.notes.iter().fold(out, |o, n| o + "\nNote: " + n)
    }

    fn strip(&self, name: &'static str, marks: Vec<f64>, span: f64, other: Option<&Heard>) -> Option<Strip<'_>> {
        let heard = self.heard.as_ref()?;
        if heard.mute() && other.is_none_or(|o| o.mute()) {
            return None;
        }
        let loud = |h: &Heard| 10f32.powf(h.peak / 20.0);
        Some(Strip { heard, name, from: self.source.from, span, marks, top: other.map_or(heard.top, |o| o.top.max(heard.top)), peak: other.map_or(loud(heard), |o| loud(o).max(loud(heard))) })
    }
}

/// Times at a steady rate, as many as fit, and where to go on if not all did.
fn steady(from: f64, to: f64, fps: f64, room: usize) -> (Vec<f64>, Option<f64>) {
    let all = (((to - from) * fps - 1e-6).ceil() as usize).max(1);
    let at = |k: usize| from + k as f64 / fps;
    ((0..all.min(room)).map(at).collect(), (all > room).then(|| at(room)))
}

/// One sheet of pictures taken at these times, numbered in this order.
pub fn film(frames: Vec<(f64, image::RgbImage)>) -> Result<Vec<u8>, String> {
    let first = frames.first().map(|(_, i)| i.dimensions()).ok_or("There is no picture.")?;
    let grid = sheet::grid(frames.len(), first, None, 0, 1);
    let cells = frames.into_iter().enumerate().map(|(i, (at, image))| {
        let (w, h) = source::fit(image.width(), image.height(), grid.cell.0, grid.cell.1);
        Cell { number: i + 1, at, image: Some(image::imageops::resize(&image, w, h, image::imageops::FilterType::Triangle)), boxed: None }
    }).collect();
    sheet::draw(vec![cells], grid, &[])
}

/// What happens in this file.
pub fn watch(path: &Path, options: &Options) -> Result<Report, String> {
    let taken = take(path, options, None)?;
    let source = &taken.source;
    let mut text = format!("{}: {}", match (&taken.seen, &taken.heard) { (Some(_), _) => "Video", _ => "Sound" }, taken.about());
    let mut cells = Vec::new();
    let mut times = Vec::new();
    let mut grid = sheet::grid(1, (1, 1), None, 0, 1);
    let strips = u32::from(taken.heard.as_ref().is_some_and(|h| !h.mute()));
    if let Some(seen) = &taken.seen {
        let frame = (source.area[2], source.area[3]);
        let mut next = None;
        if let (Some(fps), Some(sight)) = (options.fps, &source.sight) {
            let animation = matches!(sight.codec.as_str(), "gif" | "webp" | "apng");
            let rate = if animation { fps.min(100.0) } else { fps.min(sight.fps) };
            if rate < fps {
                text += &format!("\nNote: it has only {} pictures a second, so that many are shown.", trim(sight.fps));
            }
            // As many as can still be read at 200 pixels, unless size says otherwise.
            let all = ((source.to - source.from) * rate).ceil() as usize;
            grid = sheet::grid(all.min(60), frame, options.size, strips, 1);
            if options.size.is_none() && grid.cell.0 < 200 && frame.0 >= 200 {
                grid = sheet::grid(1, frame, Some(200), strips, 1);
            }
            let room = if options.size.is_none() && grid.cell.0 >= 200 { grid.room.min(60) } else { grid.room };
            (times, next) = steady(source.from, source.to, rate, room);
        } else {
            let room = options.size.map_or(FRAMES, |s| sheet::grid(1, frame, Some(s), strips, 1).room);
            times = seen.pick(room.min(FRAMES * 3));
            grid = sheet::grid(times.len(), frame, options.size, strips, 1);
        }
        let images = source.stills(&times, grid.cell)?;
        cells = images.into_iter().enumerate().map(|(i, image)| Cell { number: i + 1, at: times[i], image, boxed: None }).collect();
        text += &format!("\n\nPICTURE\n{}", seen.facts(source));
        text += "\nFrames on the sheet: number, time, what changed since the one before (places in true pixels: width x height at left,top)";
        text += &seen.story(source.area, &times);
        if let Some(next) = next {
            text += &format!("\nThe sheet is full: call again with start={next:.2} for the frames after it.");
        }
    }
    if let Some(heard) = &taken.heard {
        text += &format!("\n\nSOUND\n{}", heard.facts(source.from));
    }
    let strips: Vec<Strip> = taken.strip("", times, source.to - source.from, None).into_iter().collect();
    let picture = if cells.is_empty() && strips.is_empty() { None } else { Some(sheet::draw(if cells.is_empty() { vec![] } else { vec![cells] }, grid, &strips)?) };
    if picture.is_some() {
        text += match (taken.seen.is_some(), !strips.is_empty()) {
            (true, false) => "\n\nAttached: the frames, numbered and timed.",
            (true, true) => "\n\nAttached: the frames, numbered and timed; below them the sound: waveform, then spectrum (low pitches at the bottom, bright is loud), blue ticks where a sound starts, yellow numbers where each frame is.",
            _ => "\n\nAttached: the waveform, then the spectrum (low pitches at the bottom, bright is loud), blue ticks where a sound starts.",
        };
    }
    text += "\nTo see or hear a moment closely, call again with start and end around it (and fps or crop).";
    let sound = taken.heard.as_ref().map(|h| Trace::of(h, source.from));
    Ok(Report { text, picture, same: false, likeness: 0.0, sound })
}

fn trim(v: f64) -> String {
    let t = format!("{v:.2}");
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Times in a row, cut short when there are many.
pub(crate) fn times(all: &[f64], most: usize) -> String {
    let more = if all.len() > most { format!(" and {} more", all.len() - most) } else { String::new() };
    all.iter().take(most).map(|t| format!("{t:.2}")).collect::<Vec<_>>().join(", ") + &more
}

pub(crate) fn length(all: &[(f64, f64)]) -> f64 {
    all.iter().fold(0.0, |n, s| n + s.1 - s.0)
}

pub(crate) fn spans(all: &[(f64, f64)]) -> String {
    let more = if all.len() > 12 { format!(" and {} more", all.len() - 12) } else { String::new() };
    all.iter().take(12).map(|s| format!("{:.2}–{:.2} s", s.0, s.1)).collect::<Vec<_>>().join(", ") + &more
}

#[cfg(test)]
mod tests;
