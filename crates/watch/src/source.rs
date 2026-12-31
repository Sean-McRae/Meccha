//! Opens a file and hands out its pictures and its sound.
//!
//! Animated GIF, WebP and PNG and plain WAV are read here; everything else
//! goes through an installed ffmpeg, called directly (no shell). Files are
//! untrusted: ffmpeg may open only this one file, only as a real media
//! container (no playlists that name other files or addresses), and time,
//! memory, picture size and output are bounded.

use crate::sound::Ear;
use crate::Options;
use image::{AnimationDecoder, ImageDecoder, RgbImage};
use std::ffi::OsString;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Real media containers. Not here on purpose: hls, dash, concat, image2 and
/// other formats that are lists of further files or addresses.
pub(crate) const CONTAINERS: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,flv,live_flv,mpegts,mpeg,mpegvideo,ogg,wav,w64,mp3,flac,aac,ac3,eac3,aiff,au,caf,amr,asf,gif,apng,ivf,h264,hevc,av1,obu,m4v,h263,mjpeg,dv,mxf,rm,nut,yuv4mpegpipe,wv,ape,tta,tak,dts,truehd,opus,mpc,mpc8,voc,bink,smk,nsv,swf";
/// Pictures looked at to measure movement, and their longest side.
const FILM: f64 = 2_400.0;
const FILM_SIDE: u32 = 240;
/// More pixels than this to decode (ten minutes of 1080p at 30): key frames only.
const FULL_LOOK: f64 = 4.0e10;
const LATE: Duration = Duration::from_secs(120);
/// Decoded frames of one animation kept in memory.
const KEEP_BYTES: usize = 400 << 20;
const MAX_FRAME_PIXELS: u64 = 100_000_000;
/// What see-through parts are shown on.
const BACK: u32 = 222;

pub(crate) type Stop = Option<Arc<AtomicBool>>;

pub(crate) struct Sight {
    /// As shown: turned upright, with square pixels.
    pub w: u32,
    pub h: u32,
    /// The steps its pictures come in, and how many there are on average:
    /// fewer where some last longer.
    pub fps: f64,
    pub mean: f64,
    pub codec: String,
    index: u64,
    pixels: f64,
    square: bool,
}

pub(crate) struct Voice {
    pub rate: u32,
    pub channels: u32,
    pub codec: String,
    index: u64,
}

enum How {
    Ffmpeg,
    Animation(Vec<(f64, RgbImage)>),
    Wav { at: u64, len: u64, code: u16, bits: u16 },
}

pub(crate) struct Source {
    path: PathBuf,
    how: How,
    stop: Stop,
    pub sight: Option<Sight>,
    pub sound: Option<Voice>,
    /// Length of the whole file, and the part looked at.
    pub seconds: f64,
    pub from: f64,
    pub to: f64,
    /// The part of the picture looked at: x, y, width, height.
    pub area: [u32; 4],
    pub notes: Vec<String>,
}

/// Small grey pictures, each with the time it appears.
pub(crate) struct Film {
    pub w: usize,
    pub h: usize,
    pub at: Vec<f64>,
    pub end: f64,
    pub gray: Vec<Vec<u8>>,
    pub tint: Vec<[u8; 3]>,
    /// Only key frames, seconds apart: says nothing about movement.
    pub sparse: bool,
    /// Every picture the file has.
    pub every: bool,
}

pub(crate) enum Fail {
    Late,
    Text(String),
}

impl From<Fail> for String {
    fn from(f: Fail) -> String {
        match f {
            Fail::Late => format!("Reading this took longer than {} s and was stopped. Give start and end for a shorter part.", LATE.as_secs()),
            Fail::Text(t) => t,
        }
    }
}

pub(crate) fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let k = (max_w as f64 / w.max(1) as f64).min(max_h as f64 / h.max(1) as f64).min(1.0);
    (((w as f64 * k).round() as u32).max(1), ((h as f64 * k).round() as u32).max(1))
}

/// The time from `start` and `end`, inside a file of this length.
fn window(options: &Options, seconds: f64, other: bool) -> Result<(f64, f64), String> {
    let valid = |v: Option<f64>, name: &str| match v {
        Some(v) if !v.is_finite() || v < 0.0 => Err(format!("{name} must be a time in seconds from the beginning, 0 or more.")),
        v => Ok(v),
    };
    let first = valid(options.start, "start")?.unwrap_or(0.0);
    let end = valid(options.end, "end")?;
    let start = if other { valid(options.other_start, "the second file's start")?.unwrap_or(first) } else { first };
    if start >= seconds {
        return Err(format!("start is {start:.2} s, but the file is only {seconds:.2} s long."));
    }
    let to = end.map_or(seconds, |e| (e - first + start).min(seconds));
    if to <= start {
        return Err(format!("end ({:.2} s) must come after start ({first:.2} s).", end.unwrap_or(to)));
    }
    Ok((start, to))
}

impl Source {
    /// `like`: the picture size `crop` was given for, when this is the second file.
    pub fn open(path: &Path, options: &Options, like: Option<(u32, u32)>) -> Result<Source, String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("Cannot open {}: {e}.", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a file. Give the path of one video, animation or sound.", path.display()));
        }
        if meta.len() == 0 {
            return Err(format!("{} is empty (0 bytes): whatever wrote it has not finished, or failed.", path.display()));
        }
        let path = meccha_sys::path::canonicalize(path).map_err(|e| format!("Cannot open {}: {e}.", path.display()))?;
        let mut file = std::fs::File::open(&path).map_err(|e| format!("Cannot read {}: {e}.", path.display()))?;
        let mut head = Vec::new();
        file.by_ref().take(64).read_to_end(&mut head).map_err(|e| format!("Cannot read {}: {e}.", path.display()))?;
        let mut source = Source { path, how: How::Ffmpeg, stop: options.stop.clone(), sight: None, sound: None, seconds: 0.0, from: 0.0, to: 0.0, area: [0; 4], notes: Vec::new() };
        if let Some((rate, channels, how, seconds)) = wav(&mut file, &head) {
            source.how = how;
            source.sound = Some(Voice { rate, channels, codec: "wav".into(), index: 0 });
            source.seconds = seconds;
            (source.from, source.to) = window(options, seconds, like.is_some())?;
        } else if let Ok(format) = image::guess_format(&head) {
            source.animation(format, options, like)?;
        } else {
            source.probe()?;
            (source.from, source.to) = window(options, source.seconds, like.is_some())?;
            source.area = area(options, source.sight.as_ref().map(|s| (s.w, s.h)), like)?;
        }
        Ok(source)
    }

    fn halted(&self) -> bool {
        self.stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed))
    }

    fn animation(&mut self, format: image::ImageFormat, options: &Options, like: Option<(u32, u32)>) -> Result<(), String> {
        let bad = |e: image::ImageError| format!("This animation cannot be read: {e}. If it is damaged, make it again; ffmpeg can often convert it to mp4.");
        let still = || "This is a still picture; nothing moves in it. Look at it with the tool that opens pictures.".to_string();
        let input = BufReader::new(std::fs::File::open(&self.path).map_err(|e| e.to_string())?);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(16_384);
        limits.max_image_height = Some(16_384);
        limits.max_alloc = Some(512 << 20);
        let (frames, (w, h), codec) = match format {
            image::ImageFormat::Gif => {
                let mut d = image::codecs::gif::GifDecoder::new(input).map_err(bad)?;
                d.set_limits(limits).map_err(bad)?;
                let size = d.dimensions();
                (d.into_frames(), size, "gif")
            }
            image::ImageFormat::WebP => {
                let mut d = image::codecs::webp::WebPDecoder::new(input).map_err(bad)?;
                d.set_limits(limits).map_err(bad)?;
                if !d.has_animation() {
                    return Err(still());
                }
                let size = d.dimensions();
                (d.into_frames(), size, "webp")
            }
            image::ImageFormat::Png => {
                let d = image::codecs::png::PngDecoder::with_limits(input, limits).map_err(bad)?;
                if !d.is_apng().map_err(bad)? {
                    return Err(still());
                }
                let size = d.dimensions();
                (d.apng().map_err(bad)?.into_frames(), size, "apng")
            }
            _ => return Err(still()),
        };
        if w as u64 * h as u64 > MAX_FRAME_PIXELS {
            return Err(format!("Each frame is {w}x{h}, too large to read here. Make a smaller copy first."));
        }
        let area = area(options, Some((w, h)), like)?;
        let (from, to) = window(options, f64::INFINITY, like.is_some())?;
        let begun = Instant::now();
        let (mut at, mut count, mut kept, mut bytes) = (0.0f64, 0usize, Vec::new(), 0usize);
        for frame in frames {
            if self.halted() {
                return Err("Stopped.".into());
            }
            let frame = match frame {
                Ok(f) => f,
                Err(e) if count == 0 => return Err(bad(e)),
                Err(_) => {
                    self.notes.push(format!("The file is damaged or cut off after {at:.2} s."));
                    break;
                }
            };
            let (n, d) = frame.delay().numer_denom_ms();
            let delay = n as f64 / d.max(1) as f64 / 1000.0;
            // As browsers do: a delay of 0 or 10 ms is played as 100 ms.
            let next = at + if delay <= 0.0101 { 0.1 } else { delay };
            count += 1;
            if next > from && at < to {
                let image = frame.into_buffer();
                let [x, y, w, h] = area;
                let part = RgbImage::from_fn(w, h, |px, py| {
                    let p = image.get_pixel(x + px, y + py);
                    let a = p[3] as u32;
                    image::Rgb([0, 1, 2].map(|i| ((p[i] as u32 * a + BACK * (255 - a)) / 255) as u8))
                });
                bytes += part.as_raw().len();
                kept.push((at.max(from), part));
            }
            at = next;
            let slow = begun.elapsed() > LATE / 2;
            if at >= to && slow {
                break;
            }
            if bytes > KEEP_BYTES || slow {
                self.notes.push(format!("Too much to hold at once: read up to {at:.2} s. Call again with start={at:.2} for the rest."));
                break;
            }
        }
        if count == 1 {
            return Err(still());
        }
        if kept.is_empty() {
            return Err(format!("start is {from:.2} s, but the animation is only {at:.2} s long."));
        }
        self.seconds = at;
        (self.from, self.to) = (from, to.min(at));
        self.area = area;
        self.sight = Some(Sight { w, h, fps: count as f64 / at.max(0.001), mean: count as f64 / at.max(0.001), codec: codec.into(), index: 0, pixels: 0.0, square: true });
        self.how = How::Animation(kept);
        Ok(())
    }

    pub(crate) fn named(&self) -> OsString {
        // "file:" so that no name is taken for an option or another protocol.
        let mut name = OsString::from("file:");
        name.push(&self.path);
        name
    }

    fn probe(&mut self) -> Result<(), String> {
        let guard = |more: &[&str]| -> Vec<OsString> {
            let mut a: Vec<OsString> = ["-v", "error", "-max_alloc", "1073741824", "-protocol_whitelist", "file", "-format_whitelist", CONTAINERS].iter().chain(more).map(OsString::from).collect();
            a.push(self.named());
            a
        };
        let mut json = Vec::new();
        let said = run("ffprobe", &guard(&["-print_format", "json", "-show_format", "-show_streams"]), Duration::from_secs(30), &self.stop, 1 << 16, &mut |part| {
            json.extend_from_slice(part);
            json.len() < 8 << 20
        });
        let info: serde_json::Value = serde_json::from_slice(&json).unwrap_or_default();
        let streams = info["streams"].as_array().cloned().unwrap_or_default();
        let is = |s: &serde_json::Value, kind: &str| s["codec_type"] == kind && s["disposition"]["attached_pic"] != 1;
        if !streams.iter().any(|s| is(s, "video") || is(s, "audio")) {
            let why = match said {
                Err(Fail::Text(t)) => t,
                Err(late) => return Err(late.into()),
                Ok(t) => t,
            };
            if why.starts_with("ffprobe is not") || why == "Stopped." {
                return Err(why);
            }
            let why = why.replace(&*self.named().to_string_lossy(), "it").replace("ffprobe could not read this file: ", "");
            let cut = if why.contains("moov atom not found") { " It was cut off before it was finished (let the recording end cleanly, or write mkv or webm, which can be read half done), or it is no mp4 at all." } else { "" };
            let why = if why.is_empty() { String::new() } else { format!(" (ffprobe: {why})") };
            return Err(format!("{} holds no video or sound that can be read{why}.{cut} Check that it is complete and that it is a media file, not a playlist, page or link.", self.path.display()));
        }
        let number = |v: &serde_json::Value| v.as_f64().or_else(|| v.as_str()?.parse().ok()).filter(|n: &f64| n.is_finite());
        let ratio = |v: &serde_json::Value, by: char| {
            let (a, b) = v.as_str()?.split_once(by)?;
            let r = a.parse::<f64>().ok()? / b.parse::<f64>().ok()?;
            (r.is_finite() && r > 0.0).then_some(r)
        };
        let text = |v: &serde_json::Value| v.as_str().unwrap_or("unknown").chars().filter(|c| c.is_ascii_graphic()).take(24).collect::<String>();
        let mut seconds = number(&info["format"]["duration"]).filter(|d| *d > 0.0);
        let mut packets = None;
        if seconds.is_none() {
            // Recordings written as they ran carry no length: ask the packets.
            let (mut last, mut count, mut rest) = (0.0f64, 0usize, String::new());
            run("ffprobe", &guard(&["-show_entries", "packet=pts_time", "-select_streams", if streams.iter().any(|s| is(s, "video")) { "v:0" } else { "a:0" }, "-of", "csv=p=0"]), LATE, &self.stop, 1 << 16, &mut |part| {
                rest.push_str(&String::from_utf8_lossy(part));
                let cut = rest.rfind('\n').map_or(0, |i| i + 1);
                for t in rest[..cut].lines().filter_map(|l| l.trim_matches([',', ' ', '\r']).parse::<f64>().ok()) {
                    last = last.max(t);
                    count += 1;
                }
                rest.drain(..cut);
                rest.len() < 1 << 20
            })?;
            if count > 0 {
                let step = last / count.max(2).saturating_sub(1) as f64;
                seconds = Some(last + step.max(0.001));
                packets = (last > 0.0).then(|| 1.0 / step);
            }
        }
        self.seconds = seconds.ok_or("The file does not say how long it is and nothing in it can be timed. Convert it with ffmpeg first.")?;
        if let Some(s) = streams.iter().find(|s| is(s, "video")) {
            let (w, h) = (number(&s["width"]).unwrap_or(0.0), number(&s["height"]).unwrap_or(0.0));
            if w < 1.0 || h < 1.0 {
                return Err("The video does not say how large its picture is: it is damaged or was cut off while being written.".into());
            }
            if w * h > MAX_FRAME_PIXELS as f64 {
                return Err(format!("Each frame is {w}x{h}, too large to read here. Make a smaller copy first."));
            }
            let sar = ratio(&s["sample_aspect_ratio"], ':').filter(|r| (0.1..10.0).contains(r)).unwrap_or(1.0);
            let turned = s["side_data_list"].as_array().into_iter().flatten().find_map(|d| number(&d["rotation"])).or_else(|| number(&s["tags"]["rotate"])).unwrap_or(0.0);
            let sideways = (turned.abs() / 90.0).round() as i64 % 2 == 1;
            // ffmpeg turns the picture and its pixel shape together.
            let (w1, h1) = (((w * sar).round() as u32).max(1), h as u32);
            let (w1, h1) = if sideways { (h1, w1) } else { (w1, h1) };
            let sane = |r: &f64| (0.05..=240.0).contains(r);
            let steps = ratio(&s["r_frame_rate"], '/').filter(sane);
            let mean = ratio(&s["avg_frame_rate"], '/').filter(sane).or(packets.filter(sane)).or(steps).unwrap_or(30.0);
            let fps = steps.filter(|r| *r <= 120.0 && *r > mean * 1.03).unwrap_or(mean);
            self.sight = Some(Sight { w: w1, h: h1, fps, mean, codec: text(&s["codec_name"]), index: s["index"].as_u64().unwrap_or(0), pixels: w * h, square: (sar - 1.0).abs() < 0.001 });
        }
        if let Some(s) = streams.iter().find(|s| is(s, "audio")) {
            let rate = number(&s["sample_rate"]).unwrap_or(0.0) as u32;
            if rate > 0 {
                self.sound = Some(Voice { rate, channels: number(&s["channels"]).unwrap_or(1.0).max(1.0) as u32, codec: text(&s["codec_name"]), index: s["index"].as_u64().unwrap_or(0) });
            }
        }
        Ok(())
    }

    fn ffmpeg(&self, keys: bool, from: f64, span: f64, stream: u64) -> Vec<OsString> {
        let mut a: Vec<OsString> = ["-nostdin", "-hide_banner", "-v", "error", "-max_alloc", "1073741824", "-protocol_whitelist", "file", "-format_whitelist", CONTAINERS, "-threads", "4", "-max_pixels", "110000000"].iter().map(OsString::from).collect();
        if keys {
            a.extend(["-skip_frame".into(), "nokey".into()]);
        }
        if from > 0.0 {
            a.extend(["-ss".into(), format!("{from:.6}").into()]);
        }
        a.extend(["-t".into(), format!("{span:.6}").into(), "-i".into(), self.named(), "-map".into(), format!("0:{stream}").into(), "-sn".into(), "-dn".into()]);
        a
    }

    /// Filters that give the picture on show at 0, 1/rate, 2/rate … as it is
    /// meant to be seen. The quarter frame keeps rounding from pushing a
    /// frame to the next step.
    fn steady(&self, sight: &Sight, rate: f64) -> String {
        let [x, y, w, h] = self.area;
        let mut f = format!("setpts=PTS-{:.6}/TB,fps=fps={rate:.6}:start_time=0:round=up", 0.25 / sight.fps);
        if !sight.square {
            f += &format!(",scale={}:{},setsar=1", sight.w, sight.h);
        }
        if self.area != [0, 0, sight.w, sight.h] {
            f += &format!(",crop={w}:{h}:{x}:{y}:exact=1");
        }
        f
    }

    /// Small pictures of the whole part, to measure what happens in it.
    pub fn film(&self) -> Result<Film, String> {
        let sight = self.sight.as_ref().ok_or("no picture")?;
        let (w, h) = fit(self.area[2], self.area[3], FILM_SIDE, FILM_SIDE);
        let mut film = Film { w: w as usize, h: h as usize, at: Vec::new(), end: self.to, gray: Vec::new(), tint: Vec::new(), sparse: false, every: true };
        if let How::Animation(frames) = &self.how {
            let step = frames.len().div_ceil(FILM as usize);
            film.every = step == 1;
            for (at, image) in frames.iter().step_by(step) {
                film.add(*at, image::imageops::thumbnail(image, w, h).as_raw());
            }
            return Ok(film);
        }
        let span = self.to - self.from;
        let mut keys = sight.pixels * sight.fps * span > FULL_LOOK;
        loop {
            let rate = if keys { (FILM / 2.0 / span).min(1.0) } else { sight.fps.min(FILM / span) };
            (film.sparse, film.every) = (keys, rate >= sight.fps);
            let mut args = self.ffmpeg(keys, self.from, span, sight.index);
            args.extend(["-vf".into(), format!("{},scale={w}:{h}:flags=area", self.steady(sight, rate)).into(), "-pix_fmt".into(), "rgb24".into(), "-f".into(), "rawvideo".into(), "pipe:1".into()]);
            let size = (w * h * 3) as usize;
            let mut i = 0usize;
            let done = run("ffmpeg", &args, LATE, &self.stop, size, &mut |part| {
                if part.len() == size && i as f64 / rate < span {
                    // Between key frames the same one repeats.
                    film.add(self.from + i as f64 / rate, part);
                    let n = film.gray.len();
                    if keys && n > 1 && film.gray[n - 1] == film.gray[n - 2] {
                        film.gray.pop();
                        film.tint.pop();
                        film.at.pop();
                    }
                }
                i += 1;
                i as f64 <= FILM * 1.1 + 10.0
            });
            match done {
                Err(Fail::Late) if !keys => {
                    keys = true;
                    (film.at, film.gray, film.tint) = Default::default();
                }
                Err(Fail::Text(t)) if film.at.is_empty() || t == "Stopped." => return Err(t),
                Err(Fail::Late) => return Err(Fail::Late.into()),
                _ if film.at.is_empty() => return Err(format!("No picture could be read from {:.2} to {:.2} s. The video may end earlier than the file says; try an earlier start.", self.from, self.to)),
                _ => return Ok(film),
            }
        }
    }

    /// The pictures on show at these times, at most `max` large. One that
    /// cannot be read is left out as `None`.
    pub fn stills(&self, times: &[f64], max: (u32, u32)) -> Result<Vec<Option<RgbImage>>, String> {
        let sight = self.sight.as_ref().ok_or("no picture")?;
        let (w, h) = fit(self.area[2], self.area[3], max.0, max.1);
        if let How::Animation(frames) = &self.how {
            return Ok(times.iter().map(|t| {
                let i = frames.partition_point(|f| f.0 <= t + 0.0005).saturating_sub(1);
                Some(if (w, h) == frames[i].1.dimensions() { frames[i].1.clone() } else { image::imageops::resize(&frames[i].1, w, h, image::imageops::FilterType::Triangle) })
            }).collect());
        }
        let Some((first, last)) = times.first().copied().zip(times.last().copied()) else { return Ok(Vec::new()) };
        let size = (w * h * 3) as usize;
        let tail = |filter: String| -> Vec<OsString> { vec!["-vf".into(), format!("{filter}scale={w}:{h}:flags=area").into(), "-pix_fmt".into(), "rgb24".into(), "-f".into(), "rawvideo".into(), "pipe:1".into()] };
        if (last - first) * sight.pixels * sight.fps <= FULL_LOOK / 10.0 {
            let place = |t: f64| ((t - first) * sight.fps + 0.02).floor() as usize;
            let mut wanted: Vec<usize> = times.iter().map(|t| place(*t)).collect();
            wanted.dedup();
            let list = wanted.iter().map(|i| format!("eq(n,{i})")).collect::<Vec<_>>().join("+");
            let mut args = self.ffmpeg(false, first, last - first + 1.5 / sight.fps, sight.index);
            args.extend(tail(format!("{},select='{list}',setpts=N/({:.6}*TB),", self.steady(sight, sight.fps), sight.fps)));
            let mut got = Vec::new();
            let done = run("ffmpeg", &args, LATE, &self.stop, size, &mut |part| {
                if let Some(image) = RgbImage::from_raw(w, h, part.to_vec()) {
                    got.push(image);
                }
                got.len() < wanted.len()
            });
            match done {
                Err(e) if got.is_empty() => return Err(e.into()),
                _ => return Ok(times.iter().map(|t| wanted.iter().position(|i| *i == place(*t)).and_then(|i| got.get(i).cloned())).collect()),
            }
        }
        // Far apart: jump to each, a few at a time.
        let one = |t: f64| -> Option<RgbImage> {
            let mut got = None;
            let mut args = self.ffmpeg(false, t, 2.0, sight.index);
            args.extend(tail(format!("{},", self.steady(sight, sight.fps))));
            let _ = run("ffmpeg", &args, Duration::from_secs(20), &self.stop, size, &mut |part| {
                got = RgbImage::from_raw(w, h, part.to_vec());
                false
            });
            got
        };
        let mut out = vec![None; times.len()];
        std::thread::scope(|s| {
            for (slot, times) in out.chunks_mut(times.len().div_ceil(3)).zip(times.chunks(times.len().div_ceil(3))) {
                s.spawn(move || slot.iter_mut().zip(times).for_each(|(o, t)| *o = one(*t)));
            }
        });
        if self.halted() {
            return Err("Stopped.".into());
        }
        Ok(out)
    }

    pub fn listen(&self) -> Result<crate::sound::Heard, String> {
        let voice = self.sound.as_ref().ok_or("no sound")?;
        let span = self.to - self.from;
        if let How::Wav { at, len, code, bits } = self.how {
            let width = bits as usize / 8 * voice.channels as usize;
            let mut ear = Ear::new(voice.rate, voice.channels as usize, span);
            let mut file = std::fs::File::open(&self.path).map_err(|e| e.to_string())?;
            let skip = (self.from * voice.rate as f64).round() as u64 * width as u64;
            file.seek(SeekFrom::Start(at + skip)).map_err(|e| e.to_string())?;
            let want = ((span * voice.rate as f64).round() as u64 * width as u64).min(len.saturating_sub(skip));
            let mut input = BufReader::new(file).take(want);
            let mut part = vec![0u8; width * 16_384];
            let begun = Instant::now();
            loop {
                let n = fill(&mut input, &mut part).map_err(|e| format!("Cannot read the sound: {e}."))?;
                if self.halted() {
                    return Err("Stopped.".into());
                }
                if begun.elapsed() > LATE {
                    return Err(Fail::Late.into());
                }
                let samples: Vec<f32> = part[..n / width * width].chunks_exact(bits as usize / 8).map(|s| sample(s, code)).collect();
                ear.hear(&samples);
                if n < part.len() {
                    return ear.finish();
                }
            }
        }
        let rate = if voice.rate > 48_000 { 48_000 } else { voice.rate.max(8_000) };
        let channels = voice.channels.min(2);
        let mut ear = Ear::new(rate, channels as usize, span);
        let mut args = self.ffmpeg(false, self.from, span, voice.index);
        args.extend(["-vn", "-af", "aresample=async=1:first_pts=0", "-ar", &rate.to_string(), "-ac", &channels.to_string(), "-f", "f32le", "pipe:1"].iter().map(OsString::from));
        let most = ((span + 2.0) * rate as f64) as usize * channels as usize;
        let mut heard = 0usize;
        let mut samples = Vec::new();
        let done = run("ffmpeg", &args, LATE, &self.stop, 1 << 16, &mut |part| {
            samples.clear();
            samples.extend(part.chunks_exact(4).map(|s| f32::from_le_bytes([s[0], s[1], s[2], s[3]])));
            heard += samples.len();
            ear.hear(&samples);
            heard < most
        });
        match done {
            Err(Fail::Text(t)) if heard == 0 || t == "Stopped." => Err(t),
            Err(Fail::Late) => Err(Fail::Late.into()),
            _ => ear.finish(),
        }
    }
}

impl Film {
    fn add(&mut self, at: f64, rgb: &[u8]) {
        let mut sum = [0u64; 3];
        self.gray.push(rgb.chunks_exact(3).map(|p| {
            (0..3).for_each(|i| sum[i] += p[i] as u64);
            ((77 * p[0] as u32 + 150 * p[1] as u32 + 29 * p[2] as u32) >> 8) as u8
        }).collect());
        self.tint.push(sum.map(|s| (s / (rgb.len() as u64 / 3).max(1)) as u8));
        self.at.push(at);
    }

    /// Which picture is on show at this time.
    pub fn on_show(&self, t: f64) -> usize {
        self.at.partition_point(|a| *a <= t + 0.0005).saturating_sub(1)
    }
}

/// The crop, held to the picture. A second file of another size is cropped
/// in the same proportion.
fn area(options: &Options, size: Option<(u32, u32)>, like: Option<(u32, u32)>) -> Result<[u32; 4], String> {
    let Some((w, h)) = size else { return Ok([0; 4]) };
    let Some(c) = options.crop else { return Ok([0, 0, w, h]) };
    let c = match like {
        Some((lw, lh)) if (lw, lh) != (w, h) => {
            let (kx, ky) = (w as f64 / lw.max(1) as f64, h as f64 / lh.max(1) as f64);
            [c[0] as f64 * kx, c[1] as f64 * ky, c[2] as f64 * kx, c[3] as f64 * ky].map(|v| v.round() as u32)
        }
        _ => c,
    };
    if c[0] >= w || c[1] >= h || c[2] == 0 || c[3] == 0 {
        return Err(format!("crop [{}, {}, {}, {}] holds nothing of the picture, which is {w}x{h}. Give [x, y, width, height] inside it.", c[0], c[1], c[2], c[3]));
    }
    Ok([c[0], c[1], c[2].min(w - c[0]), c[3].min(h - c[1])])
}

/// Where the samples of a plain WAV file are. Other encodings go to ffmpeg.
fn wav(file: &mut std::fs::File, head: &[u8]) -> Option<(u32, u32, How, f64)> {
    if head.len() < 44 || &head[..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return None;
    }
    let whole = file.metadata().ok()?.len();
    let (mut at, mut format) = (12u64, None);
    for _ in 0..64 {
        let mut name = [0u8; 8];
        file.seek(SeekFrom::Start(at)).ok()?;
        file.read_exact(&mut name).ok()?;
        let size = u32::from_le_bytes([name[4], name[5], name[6], name[7]]) as u64;
        if &name[..4] == b"fmt " {
            let mut b = Vec::new();
            file.by_ref().take(size.min(64)).read_to_end(&mut b).ok()?;
            if b.len() < 16 {
                return None;
            }
            let two = |i: usize| Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]));
            let code = if two(0)? == 0xFFFE { two(24)? } else { two(0)? };
            format = Some((code, two(2)?, u32::from_le_bytes([b[4], b[5], b[6], b[7]]), two(14)?));
        } else if &name[..4] == b"data" {
            let (code, channels, rate, bits) = format?;
            if !matches!((code, bits), (1, 8 | 16 | 24 | 32) | (3, 32)) || channels == 0 || channels > 64 || !(1_000..=768_000).contains(&rate) {
                return None;
            }
            // Written as it was recorded: the size may be missing.
            let left = whole.saturating_sub(at + 8);
            let len = if size == 0 { left } else { size.min(left) };
            let frame = bits as u64 / 8 * channels as u64;
            let seconds = (len / frame) as f64 / rate as f64;
            return (seconds > 0.0).then_some((rate, channels as u32, How::Wav { at: at + 8, len, code, bits }, seconds));
        }
        at += 8 + size + (size & 1);
    }
    None
}

fn sample(s: &[u8], code: u16) -> f32 {
    match (code, s) {
        (3, [a, b, c, d]) => f32::from_le_bytes([*a, *b, *c, *d]),
        (_, [a]) => (*a as f32 - 128.0) / 128.0,
        (_, [a, b]) => i16::from_le_bytes([*a, *b]) as f32 / 32_768.0,
        (_, [a, b, c]) => (i32::from_le_bytes([0, *a, *b, *c]) >> 8) as f32 / 8_388_608.0,
        (_, [a, b, c, d]) => i32::from_le_bytes([*a, *b, *c, *d]) as f32 / 2_147_483_648.0,
        _ => 0.0,
    }
}

/// Reads until the buffer is full or the input ends.
fn fill(input: &mut impl Read, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buffer.len() {
        match input.read(&mut buffer[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Runs a program without a shell and hands over what it writes in parts of
/// `chunk` bytes (the last may be shorter) until `take` says enough. Gives
/// back its last complaint, if any.
pub(crate) fn run(program: &str, args: &[OsString], limit: Duration, stop: &Stop, chunk: usize, take: &mut dyn FnMut(&[u8]) -> bool) -> Result<String, Fail> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).env_remove("FFREPORT");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setrlimit is async-signal-safe and touches only the child.
        unsafe {
            command.pre_exec(|| {
                let most = libc::rlimit { rlim_cur: 6 << 30, rlim_max: 6 << 30 };
                libc::setrlimit(libc::RLIMIT_AS, &most);
                Ok(())
            });
        }
    }
    let mut child = command.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Fail::Text(format!("{program} is not installed, and this file needs it. Install ffmpeg (Debian/Ubuntu: sudo apt install ffmpeg; Fedora: sudo dnf install ffmpeg; macOS: brew install ffmpeg; Windows: winget install ffmpeg), then call this again. Animated GIF, WebP, PNG and WAV files are read without it.")),
        _ => Fail::Text(format!("{program} could not be started: {e}.")),
    })?;
    let (mut out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let child: Mutex<Child> = Mutex::new(child);
    let (done, late, halted) = (AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false));
    let kill = || {
        let _ = child.lock().unwrap_or_else(|e| e.into_inner()).kill();
    };
    let begun = Instant::now();
    let (status, said) = std::thread::scope(|s| {
        let guard = s.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                halted.store(stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)), Ordering::Relaxed);
                late.store(begun.elapsed() > limit, Ordering::Relaxed);
                if halted.load(Ordering::Relaxed) || late.load(Ordering::Relaxed) {
                    kill();
                    break;
                }
                std::thread::park_timeout(Duration::from_millis(40));
            }
        });
        let words = s.spawn(move || {
            let mut said = Vec::new();
            let _ = err.by_ref().take(16 << 10).read_to_end(&mut said);
            let _ = std::io::copy(&mut err, &mut std::io::sink());
            said
        });
        let mut part = vec![0u8; chunk];
        let mut enough = false;
        while let Ok(n) = fill(&mut out, &mut part) {
            if n > 0 && !take(&part[..n]) {
                enough = true;
                kill();
                break;
            }
            if n < chunk {
                break;
            }
        }
        drop(out);
        let status = loop {
            match child.lock().unwrap_or_else(|e| e.into_inner()).try_wait() {
                Ok(Some(s)) => break enough || s.success(),
                Ok(None) => {}
                Err(_) => break false,
            }
            std::thread::sleep(Duration::from_millis(3));
        };
        done.store(true, Ordering::Relaxed);
        guard.thread().unpark();
        (status, words.join().unwrap_or_default())
    });
    if halted.into_inner() {
        return Err(Fail::Text("Stopped.".into()));
    }
    if late.into_inner() {
        return Err(Fail::Late);
    }
    let said = String::from_utf8_lossy(&said);
    let mut lines: Vec<&str> = said.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let lines = lines.split_off(lines.len().saturating_sub(2)).join("; ");
    let last: String = lines.chars().filter(|c| !c.is_control()).take(400).collect();
    if status { Ok(last) } else { Err(Fail::Text(format!("{program} could not read this file: {}", if last.is_empty() { "it gave no reason" } else { &last }))) }
}
