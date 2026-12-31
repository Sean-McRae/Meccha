//! A film of what is there: the pictures of any [`Views`] are written as they
//! come, with chapters and, where somebody speaks, their sentences.
//!
//! The film has a clock of its own. It stands still while nothing can be seen
//! and, after a moment, while nothing changes: whoever shows something thinks
//! in between. It goes on with the last picture where a sentence takes longer
//! than what is shown. An installed ffmpeg writes it, called directly, first
//! into a file that can be played also when it breaks off in the middle.

use crate::stream::{ffmpeg, last_words, not_started, Look, Views};
use image::{imageops, Rgb, RgbImage};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Pictures in a second of the film, and at least. A source gives fewer; the
/// last one stays until the next.
const RATE: u32 = 15;
const RATE_LEAST: u32 = 5;
/// So many points of a picture are written that often. Larger ones come more
/// seldom, or a slow computer would fall behind what happens.
const POINTS: u64 = 2_500_000;
/// How long a standstill lasts in the film, if nobody says otherwise.
pub const STILL: f64 = 2.0;
/// How long a source may take until its first picture.
const FIRST: Duration = Duration::from_secs(15);
/// Samples in a second of the sound.
const SOUND: u32 = 24_000;
/// Between two sentences.
const BREATH: f64 = 0.3;
/// The film ends no sooner than this after its last picture came.
const LAST: f64 = 0.5;
/// Around a picture that has another shape than the first.
const EDGE: Rgb<u8> = Rgb([24, 24, 24]);

/// Opens the source, on the thread that will ask it for pictures.
pub type Opens = Box<dyn FnOnce() -> Result<Box<dyn Views>, String> + Send>;

#[derive(Clone, Debug, PartialEq)]
pub struct Chapter {
    /// Seconds from the beginning of the film.
    pub at: f64,
    pub title: String,
}

/// A time in which nothing could be seen. It is not in the film.
#[derive(Clone, Debug, PartialEq)]
pub struct Unseen {
    /// Where in the film it would be.
    pub at: f64,
    pub seconds: f64,
    pub why: String,
}

#[derive(Clone, Debug)]
pub struct Done {
    pub path: PathBuf,
    pub seconds: f64,
    pub size: (u32, u32),
    pub chapters: Vec<Chapter>,
    /// Seconds in which nothing changed that are not in the film.
    pub left_out: f64,
    /// Seconds in which the last picture stood until a sentence was over.
    pub held: f64,
    pub unseen: Vec<Unseen>,
    /// The source ended by itself, and why.
    pub over: Option<String>,
    /// Pictures the source gave in a second.
    pub pace: f64,
    /// Whether browsers play it: some ffmpegs cannot write such a film.
    pub in_browsers: bool,
}

enum Order {
    Chapter { title: String, sound: Option<(u32, Vec<f32>)>, tell: Sender<Result<f64, String>> },
    End,
}

/// A film that is being made. Dropped without [`Recording::end`], it is
/// finished all the same.
pub struct Recording {
    orders: Sender<Order>,
    thread: Option<JoinHandle<Result<Done, String>>>,
    size: (u32, u32),
}

impl Recording {
    /// Begins a new film at `path`, which ends in .mp4 and is not there yet.
    /// `still`: how many seconds of a standstill are shown; `None`: all.
    /// Returns with the first picture.
    pub fn begin(path: &Path, opens: Opens, still: Option<f64>) -> Result<Recording, String> {
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) {
            return Err(format!("{} must end in .mp4: that is what is written.", path.display()));
        }
        // Also what is left of one that broke off.
        if let Some(there) = [path.to_path_buf(), part(path, "mkv"), part(path, "mp4")].iter().find(|p| p.exists()) {
            return Err(format!("There is a {} already, and it is left as it is. Give another name.", there.display()));
        }
        if let Some(folder) = path.parent().filter(|f| !f.as_os_str().is_empty()) {
            std::fs::create_dir_all(folder).map_err(|e| format!("The folder {} cannot be made: {e}.", folder.display()))?;
        }
        let how = Encoder::find()?;
        let (orders, given) = channel();
        let (ready, begun) = channel();
        let given_up = Arc::new(AtomicBool::new(false));
        let (to, gone) = (path.to_path_buf(), given_up.clone());
        let thread = std::thread::Builder::new()
            .name("record".into())
            .spawn(move || {
                let first = opens().and_then(|views| first(views, &gone)).and_then(|(views, image)| Making::new(&to, how, &image).map(|making| (views, making)));
                match first {
                    Ok((views, making)) => {
                        if ready.send(Ok(making.size)).is_err() || gone.load(Ordering::SeqCst) {
                            making.throw_away();
                            return Err(String::new());
                        }
                        makes(views, making, &given, still)
                    }
                    Err(why) => {
                        let _ = ready.send(Err(why));
                        Err(String::new())
                    }
                }
            })
            .map_err(|e| format!("The recording could not begin: {e}."))?;
        match begun.recv_timeout(FIRST) {
            Ok(Ok(size)) => Ok(Recording { orders, thread: Some(thread), size }),
            Ok(Err(why)) => Err(why),
            Err(_) => {
                given_up.store(true, Ordering::SeqCst);
                Err(format!("No picture came within {} seconds, so nothing is recorded.", FIRST.as_secs()))
            }
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// A new chapter begins, after the sentence of the one before. `sound`
    /// is spoken from its beginning on: samples of one side, and how many a
    /// second. Gives where in the film it begins.
    pub fn chapter(&self, title: &str, sound: Option<(u32, Vec<f32>)>) -> Result<f64, String> {
        let gone = |_| "The recording has ended.".to_string();
        let (tell, told) = channel();
        self.orders.send(Order::Chapter { title: title.to_string(), sound, tell }).map_err(|_| gone(()))?;
        told.recv().map_err(|_| gone(()))?
    }

    /// Ends it and puts the film together.
    pub fn end(mut self) -> Result<Done, String> {
        let _ = self.orders.send(Order::End);
        let thread = self.thread.take().expect("ended once");
        thread.join().unwrap_or_else(|_| Err("The recording broke off.".into()))
    }
}

/// Waits for a first picture.
fn first(mut views: Box<dyn Views>, given_up: &AtomicBool) -> Result<(Box<dyn Views>, RgbImage), String> {
    loop {
        match views.next() {
            Look::New(_, image) => return Ok((views, image)),
            Look::Unseen(_, why) => return Err(format!("It cannot be seen now: {why}.")),
            Look::Gone(why) => return Err(if why.is_empty() { "There is nothing to see.".into() } else { format!("There is nothing to see: {why}.") }),
            Look::Same(_) => {}
        }
        if given_up.load(Ordering::SeqCst) {
            return Err(String::new());
        }
    }
}

/// From the first picture to the finished film.
fn makes(mut views: Box<dyn Views>, mut film: Making, orders: &Receiver<Order>, still: Option<f64>) -> Result<Done, String> {
    let mut clock = Instant::now();
    let mut over = None;
    loop {
        // Once the source has ended only words can still come.
        let order = if over.is_some() {
            orders.recv_timeout(Duration::from_secs(3600)).map_err(|e| e == RecvTimeoutError::Disconnected)
        } else {
            orders.try_recv().map_err(|e| e == TryRecvError::Disconnected)
        };
        match order {
            Ok(Order::Chapter { title, sound, tell }) => {
                let at = film.chapter(&title, sound);
                let _ = tell.send(at.clone());
                match at {
                    Ok(_) => continue,
                    Err(why) => return Err(film.broke(why)),
                }
            }
            Ok(Order::End) | Err(true) => return film.finish(over),
            Err(false) => {}
        }
        if over.is_some() {
            continue;
        }
        let look = views.next();
        let passed = clock.elapsed().as_secs_f64();
        clock = Instant::now();
        // What was there until now belongs to the time until now.
        let went = match &look {
            Look::Unseen(_, why) => {
                film.unseen(passed, why);
                Ok(())
            }
            _ => film.goes_on(passed, still),
        };
        if let Err(why) = went {
            return Err(film.broke(why));
        }
        match look {
            Look::New(_, image) => film.shows(&image),
            Look::Gone(why) => over = Some(why),
            Look::Same(_) | Look::Unseen(..) => {}
        }
    }
}

/// The film as far as it is made.
struct Making {
    path: PathBuf,
    size: (u32, u32),
    rate: u32,
    how: Encoder,
    writer: Writer,
    /// What is there now, in the shape of the film.
    image: RgbImage,
    /// How it was when something changed last.
    mark: RgbImage,
    still_for: f64,
    /// Pictures written, and time that is not one yet.
    written: u64,
    credit: f64,
    chapters: Vec<Chapter>,
    /// The sentences, each with the sample it begins at.
    spoken: Vec<(u64, Vec<i16>)>,
    /// When the last sentence is over.
    speaks_until: f64,
    left_out: f64,
    held: f64,
    unseen: Vec<Unseen>,
    seen_for: f64,
    pictures: u64,
}

impl Making {
    fn new(path: &Path, how: Encoder, first: &RgbImage) -> Result<Making, String> {
        // The usual way of a film to keep its colors wants even sides.
        let even = |side: u32| (side & !1).max(16);
        let size = (even(first.width()), even(first.height()));
        let rate = rate(size);
        let writer = Writer::start(&part(path, "mkv"), how, size, rate)?;
        let image = shaped(first, size);
        Ok(Making {
            path: path.to_path_buf(), size, rate, how, writer, mark: image.clone(), image, still_for: 0.0, written: 0, credit: 0.0, chapters: Vec::new(), spoken: Vec::new(),
            speaks_until: 0.0, left_out: 0.0, held: 0.0, unseen: Vec::new(), seen_for: 0.0, pictures: 1,
        })
    }

    /// The seconds the film has so far.
    fn at(&self) -> f64 {
        self.written as f64 / f64::from(self.rate)
    }

    fn writes(&mut self, pictures: u64) -> Result<(), String> {
        for _ in 0..pictures {
            self.writer.write(self.image.as_raw())?;
            self.written += 1;
        }
        Ok(())
    }

    /// The last picture stays until the film is this long.
    fn holds_until(&mut self, at: f64) -> Result<(), String> {
        // A hair more than a whole picture is that picture.
        let whole = (at * f64::from(self.rate) - 1e-6).ceil() as u64;
        let more = whole.saturating_sub(self.written);
        self.held += more as f64 / f64::from(self.rate);
        self.writes(more)
    }

    fn goes_on(&mut self, passed: f64, still: Option<f64>) -> Result<(), String> {
        self.seen_for += passed;
        self.still_for += passed;
        // Somebody speaks: then it is no standstill.
        if still.is_some_and(|most| self.still_for > most) && self.at() >= self.speaks_until {
            self.left_out += passed;
            return Ok(());
        }
        self.credit += passed;
        let whole = (self.credit * f64::from(self.rate)) as u64;
        self.credit -= whole as f64 / f64::from(self.rate);
        self.writes(whole)
    }

    fn shows(&mut self, image: &RgbImage) {
        self.pictures += 1;
        self.image = shaped(image, self.size);
        if changed(&self.mark, &self.image) {
            self.mark = self.image.clone();
            self.still_for = 0.0;
        }
    }

    fn unseen(&mut self, passed: f64, why: &str) {
        let at = self.at();
        match self.unseen.last_mut() {
            Some(last) if last.why == why && last.at == at => last.seconds += passed,
            _ => self.unseen.push(Unseen { at, seconds: passed, why: why.to_string() }),
        }
    }

    fn chapter(&mut self, title: &str, sound: Option<(u32, Vec<f32>)>) -> Result<f64, String> {
        self.holds_until(self.speaks_until)?;
        let at = self.at();
        // What is said right after the beginning is for the beginning.
        let begins = if self.chapters.is_empty() && at < 1.0 { 0.0 } else { at };
        // One that nothing was shown in is no chapter.
        if self.chapters.last().is_some_and(|last| last.at == begins) {
            self.chapters.pop();
        }
        self.chapters.push(Chapter { at: begins, title: title.split_whitespace().collect::<Vec<_>>().join(" ") });
        if let Some((rate, samples)) = sound.filter(|(rate, samples)| *rate > 0 && !samples.is_empty()) {
            let samples = to_rate(&samples, rate);
            self.speaks_until = at + samples.len() as f64 / f64::from(SOUND) + BREATH;
            self.spoken.push(((at * f64::from(SOUND)).round() as u64, samples));
        }
        self.still_for = 0.0;
        Ok(begins)
    }

    /// It could not be finished; what there is of it is told.
    fn broke(self, why: String) -> String {
        let part = part(&self.path, "mkv");
        drop(self.writer);
        match std::fs::metadata(&part) {
            Ok(m) if m.len() > 0 => format!("{why} What was recorded until then is in {}.", part.display()),
            _ => why,
        }
    }

    fn throw_away(self) {
        let part = part(&self.path, "mkv");
        drop(self.writer);
        let _ = std::fs::remove_file(part);
    }

    fn finish(mut self, over: Option<String>) -> Result<Done, String> {
        let last = (LAST * f64::from(self.rate)).ceil() as u64;
        let written = self.holds_until(self.speaks_until).and_then(|()| self.writes(last)).and_then(|()| self.writer.end());
        if let Err(why) = written {
            return Err(self.broke(why));
        }
        let seconds = self.at();
        if let Err(why) = put_together(&self.path, seconds, &self.chapters, &self.spoken) {
            return Err(self.broke(why));
        }
        for kind in ["mkv", "wav", "txt"] {
            let _ = std::fs::remove_file(part(&self.path, kind));
        }
        Ok(Done {
            pace: if self.seen_for > 0.0 { self.pictures as f64 / self.seen_for } else { 0.0 },
            path: self.path, seconds, size: self.size, chapters: self.chapters, left_out: self.left_out, held: self.held, unseen: self.unseen, over, in_browsers: self.how != Encoder::Plain,
        })
    }
}

fn rate((w, h): (u32, u32)) -> u32 {
    let points = (u64::from(w) * u64::from(h)).max(1);
    ((u64::from(RATE) * POINTS / points) as u32).clamp(RATE_LEAST, RATE)
}

/// A file beside the film that is there while it is made.
fn part(path: &Path, kind: &str) -> PathBuf {
    path.with_extension(format!("part.{kind}"))
}

/// `image` in the shape of the film: as it is where it fits, else smaller,
/// and in the middle.
fn shaped(image: &RgbImage, (w, h): (u32, u32)) -> RgbImage {
    if image.dimensions() == (w, h) {
        return image.clone();
    }
    let mut out = RgbImage::from_pixel(w, h, EDGE);
    // One line too many is cut and no reason to draw it anew.
    let small;
    let image = if image.width() > w + 1 || image.height() > h + 1 {
        let (sw, sh) = crate::source::fit(image.width(), image.height(), w, h);
        small = imageops::resize(image, sw, sh, imageops::FilterType::Triangle);
        &small
    } else {
        image
    };
    let middle = |all: u32, part: u32| i64::from(all.saturating_sub(part) / 2);
    imageops::replace(&mut out, image, middle(w, image.width()), middle(h, image.height()));
    out
}

/// Whether something happened between two pictures. A caret that blinks is
/// nothing; letters that are typed add up to something.
fn changed(before: &RgbImage, now: &RgbImage) -> bool {
    let enough = (before.as_raw().len() / 3 / 13_000).max(60);
    let mut count = 0;
    for (a, b) in before.as_raw().chunks_exact(3).zip(now.as_raw().chunks_exact(3)) {
        if a != b && a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 8) {
            count += 1;
            if count > enough {
                return true;
            }
        }
    }
    false
}

/// Samples as the sound of the film has them.
fn to_rate(samples: &[f32], rate: u32) -> Vec<i16> {
    let count = (samples.len() as u64 * u64::from(SOUND) / u64::from(rate)) as usize;
    let step = f64::from(rate) / f64::from(SOUND);
    (0..count)
        .map(|n| {
            let at = n as f64 * step;
            let (low, part) = (at as usize, at.fract() as f32);
            let a = samples.get(low).copied().unwrap_or(0.0);
            let b = samples.get(low + 1).copied().unwrap_or(a);
            ((a + (b - a) * part).clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16
        })
        .collect()
}

/// What of an ffmpeg writes the pictures: not every one has the same parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoder {
    X264,
    Open,
    Apple,
    Windows,
    /// In every ffmpeg. Players take it, browsers do not.
    Plain,
}

impl Encoder {
    const ALL: [(Encoder, &'static str); 5] = [(Encoder::X264, "libx264"), (Encoder::Open, "libopenh264"), (Encoder::Apple, "h264_videotoolbox"), (Encoder::Windows, "h264_mf"), (Encoder::Plain, "mpeg4")];

    fn find() -> Result<Encoder, String> {
        let list = ffmpeg().args(["-hide_banner", "-v", "error", "-encoders"]).stdin(Stdio::null()).output().map_err(|e| not_started(&e, "a recording"))?;
        Encoder::among(&String::from_utf8_lossy(&list.stdout)).ok_or_else(|| "The ffmpeg here cannot write a film: it has no part for that. A complete ffmpeg can.".into())
    }

    fn among(list: &str) -> Option<Encoder> {
        Encoder::ALL.iter().find(|(_, name)| list.lines().any(|line| line.split_whitespace().nth(1) == Some(*name))).map(|(how, _)| *how)
    }

    fn words(self) -> Vec<&'static str> {
        let name = Encoder::ALL.iter().find(|(how, _)| *how == self).map_or("mpeg4", |(_, name)| *name);
        let mut out = vec!["-c:v", name];
        let more: &[&str] = match self {
            // Keeps no picture back: if it breaks off, what was given is there.
            Encoder::X264 => &["-preset", "veryfast", "-crf", "20", "-tune", "zerolatency"],
            Encoder::Plain => &["-q:v", "3"],
            _ => &["-b:v", "4M"],
        };
        out.extend(more);
        out
    }
}

/// An ffmpeg that is given one picture after the other.
struct Writer {
    child: Child,
    to: Option<ChildStdin>,
    said: Arc<Mutex<String>>,
    words: Option<JoinHandle<()>>,
}

impl Writer {
    fn start(path: &Path, how: Encoder, (w, h): (u32, u32), rate: u32) -> Result<Writer, String> {
        let mut child = ffmpeg()
            .args(["-hide_banner", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-video_size", &format!("{w}x{h}"), "-framerate", &rate.to_string(), "-i", "pipe:0", "-an"])
            .args(["-vf", "scale=out_color_matrix=bt709:out_range=tv"])
            .args(how.words())
            // A whole picture every two seconds: a player can begin there.
            .args(["-g", &(2 * rate).to_string(), "-pix_fmt", "yuv420p", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"])
            // Written down at once, and in short parts: ended in the middle,
            // even by force, it can be played up to there.
            .args(["-flush_packets", "1", "-cluster_time_limit", "500", "-f", "matroska"])
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| not_started(&e, "a recording"))?;
        let (to, err) = (child.stdin.take(), child.stderr.take().expect("piped"));
        let (said, words) = last_words(err);
        Ok(Writer { child, to, said, words })
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        let Some(to) = &mut self.to else { return Err("The film is closed already.".into()) };
        match to.write_all(bytes) {
            Ok(()) => Ok(()),
            // Its own words say more than that nobody listens any more.
            Err(e) => Err(self.end().err().unwrap_or_else(|| format!("The film could not be written: {e}."))),
        }
    }

    /// No picture comes any more; waits until all are written.
    fn end(&mut self) -> Result<(), String> {
        drop(self.to.take());
        let good = self.child.wait().is_ok_and(|s| s.success());
        if let Some(words) = self.words.take() {
            let _ = words.join();
        }
        let said = self.said.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if good { Ok(()) } else { Err(format!("ffmpeg could not write the film: {}.", if said.is_empty() { "it gave no reason" } else { said.trim_end_matches('.') })) }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // Given no more, it closes its file by itself.
        drop(self.to.take());
        let _ = self.child.wait();
    }
}

/// The pictures with the sentences and the chapters, as one file.
fn put_together(path: &Path, seconds: f64, chapters: &[Chapter], spoken: &[(u64, Vec<i16>)]) -> Result<(), String> {
    let file = |kind: &str| part(path, kind);
    let failed = |e: std::io::Error| format!("The film could not be put together: {e}.");
    let mut command = ffmpeg();
    command.args(["-hide_banner", "-v", "error", "-y", "-i"]).arg(file("mkv"));
    let mut maps = vec!["-map".to_string(), "0:v".into()];
    let mut inputs = 1;
    if !spoken.is_empty() {
        write_sound(&file("wav"), (seconds * f64::from(SOUND)).round() as u64, spoken).map_err(failed)?;
        command.arg("-i").arg(file("wav"));
        maps.extend(["-map".into(), format!("{inputs}:a")]);
        inputs += 1;
    }
    if !chapters.is_empty() {
        std::fs::write(file("txt"), contents(chapters, seconds)).map_err(failed)?;
        command.args(["-f", "ffmetadata", "-i"]).arg(file("txt"));
        maps.extend(["-map_metadata".into(), inputs.to_string(), "-map_chapters".into(), inputs.to_string()]);
    }
    let whole = file("mp4");
    let out = command.args(maps).args(["-c:v", "copy", "-c:a", "aac", "-b:a", "96k", "-movflags", "+faststart", "-f", "mp4"]).arg(&whole).stdin(Stdio::null()).output().map_err(failed)?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&whole);
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(format!("The film could not be put together: {}.", said.trim().lines().last().unwrap_or("ffmpeg gave no reason").trim_end_matches('.')));
    }
    // Something of that name may have come in the meantime.
    if path.exists() {
        return Err(format!("There is a {} by now, and it is left as it is. The finished film is {}.", path.display(), whole.display()));
    }
    std::fs::rename(&whole, path).map_err(failed)
}

/// The chapters as ffmpeg reads them.
fn contents(chapters: &[Chapter], seconds: f64) -> String {
    let mut out = String::from(";FFMETADATA1\n");
    let thousandths = |s: f64| (s * 1000.0).round() as u64;
    for (n, chapter) in chapters.iter().enumerate() {
        let from = thousandths(chapter.at);
        let to = thousandths(chapters.get(n + 1).map_or(seconds, |next| next.at)).max(from + 1);
        let mut title = String::new();
        for c in chapter.title.chars().filter(|c| !c.is_control()) {
            if matches!(c, '=' | ';' | '#' | '\\') {
                title.push('\\');
            }
            title.push(c);
        }
        out += &format!("[CHAPTER]\nTIMEBASE=1/1000\nSTART={from}\nEND={to}\ntitle={title}\n");
    }
    out
}

/// One WAV of `count` samples: the sentences at their places, else silence.
fn write_sound(path: &Path, count: u64, spoken: &[(u64, Vec<i16>)]) -> std::io::Result<()> {
    let bytes = u32::try_from(count * 2).unwrap_or(u32::MAX - 36);
    let mut to = BufWriter::new(std::fs::File::create(path)?);
    to.write_all(b"RIFF")?;
    to.write_all(&(bytes + 36).to_le_bytes())?;
    to.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0")?;
    to.write_all(&SOUND.to_le_bytes())?;
    to.write_all(&(SOUND * 2).to_le_bytes())?;
    to.write_all(b"\x02\0\x10\0data")?;
    to.write_all(&bytes.to_le_bytes())?;
    let mut at = 0;
    for (from, samples) in spoken {
        silence(&mut to, from.saturating_sub(at))?;
        at = at.max(*from);
        for sample in samples {
            to.write_all(&sample.to_le_bytes())?;
        }
        at += samples.len() as u64;
    }
    silence(&mut to, count.saturating_sub(at))?;
    to.flush()
}

fn silence(to: &mut impl Write, samples: u64) -> std::io::Result<()> {
    std::io::copy(&mut std::io::repeat(0).take(samples * 2), to).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// A page with a square on it, as `steps` tells at each time.
    struct Drawn<F: FnMut(f64) -> Look> {
        begun: Instant,
        steps: F,
    }

    impl<F: FnMut(f64) -> Look> Views for Drawn<F> {
        fn next(&mut self) -> Look {
            std::thread::sleep(Duration::from_millis(80));
            (self.steps)(self.begun.elapsed().as_secs_f64())
        }
    }

    fn drawn(steps: impl FnMut(f64) -> Look + Send + 'static) -> Opens {
        Box::new(move || Ok(Box::new(Drawn { begun: Instant::now(), steps }) as Box<dyn Views>))
    }

    fn page(w: u32, h: u32, x: u32, color: [u8; 3]) -> RgbImage {
        RgbImage::from_fn(w, h, |px, py| if (x..x + 80).contains(&px) && (40..120).contains(&py) { Rgb(color) } else { Rgb([240, 240, 240]) })
    }

    fn folder(name: &str) -> Option<PathBuf> {
        let there = Command::new("ffprobe").arg("-version").output().is_ok() && Encoder::find().is_ok();
        if !there {
            assert!(std::env::var_os("MECCHA_HAS_FFMPEG").is_none(), "no ffmpeg that writes a film");
            println!("skipped: no ffmpeg here");
            return None;
        }
        let dir = std::env::temp_dir().join(format!("meccha-record-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Some(dir)
    }

    fn told(path: &Path) -> serde_json::Value {
        let out = Command::new("ffprobe").args(["-v", "error", "-count_frames", "-show_format", "-show_streams", "-show_chapters", "-of", "json"]).arg(path).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// The color at one place of the film at one second.
    fn color(path: &Path, second: f64, x: u32, y: u32) -> [u8; 3] {
        let out = Command::new("ffmpeg").args(["-v", "error", "-ss", &second.to_string(), "-i"]).arg(path).args(["-frames:v", "1", "-vf", &format!("scale=in_color_matrix=bt709,format=rgb24,crop=1:1:{x}:{y}"), "-f", "rawvideo", "pipe:1"]).output().unwrap();
        out.stdout[..3].try_into().unwrap()
    }

    fn near(a: [u8; 3], b: [u8; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 25)
    }

    #[test]
    fn a_film_has_its_chapters_and_sentences_where_they_belong() {
        let Some(dir) = folder("chapters") else { return };
        let path = dir.join("steps.mp4");
        // Red for a second, then green, on a page with odd sides.
        let film = Recording::begin(&path, drawn(|t| Look::New(Instant::now(), page(641, 361, 100, if t < 1.0 { [220, 30, 30] } else { [30, 160, 30] }))), None).unwrap();
        assert_eq!(film.size(), (640, 360));
        let tone: Vec<f32> = (0..16_000 * 3).map(|n| (n as f32 * 0.17).sin() * 0.5).collect();
        assert_eq!(film.chapter("Red; then = green", Some((16_000, tone))), Ok(0.0));
        std::thread::sleep(Duration::from_millis(1500));
        // Too early: the sentence takes three seconds.
        let second = film.chapter("Second\nstep", None).unwrap();
        assert!((3.2..3.9).contains(&second), "{second}");
        std::thread::sleep(Duration::from_millis(600));
        let done = film.end().unwrap();
        println!("{done:?}");
        assert!(done.held > 1.2 && done.held < 2.2 && done.left_out == 0.0 && done.unseen.is_empty() && done.over.is_none());
        let all = told(&path);
        let titles: Vec<&str> = all["chapters"].as_array().unwrap().iter().map(|c| c["tags"]["title"].as_str().unwrap()).collect();
        assert_eq!(titles, ["Red; then = green", "Second step"]);
        let begins: f64 = all["chapters"][1]["start_time"].as_str().unwrap().parse().unwrap();
        let length: f64 = all["format"]["duration"].as_str().unwrap().parse().unwrap();
        assert!((begins - second).abs() < 0.01 && (length - done.seconds).abs() < 0.15, "{begins} {length} {}", done.seconds);
        assert!(near(color(&path, 0.4, 140, 80), [220, 30, 30]), "{:?}", color(&path, 0.4, 140, 80));
        assert!(near(color(&path, 2.5, 140, 80), [30, 160, 30]), "{:?}", color(&path, 2.5, 140, 80));
        // Spoken from the beginning for three seconds, then quiet.
        let loud = |from: &str, long: &str| {
            let out = Command::new("ffmpeg").args(["-v", "error", "-ss", from, "-t", long, "-i"]).arg(&path).args(["-map", "0:a", "-f", "s16le", "-c:a", "pcm_s16le", "pipe:1"]).output().unwrap();
            out.stdout.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs()).max().unwrap_or(0)
        };
        assert!(loud("0.2", "2.5") > 8_000 && loud("3.4", "0.4") < 200, "{} {}", loud("0.2", "2.5"), loud("3.4", "0.4"));
        // Nothing is left beside it, and it is not written over.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert!(Recording::begin(&path, drawn(|_| Look::Same(Instant::now())), None).is_err_and(|why| why.contains("already")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_standstill_is_shortened_and_what_cannot_be_seen_is_told() {
        let Some(dir) = folder("still") else { return };
        let path = dir.join("still.mp4");
        // Still for three seconds, then covered for one, then something new.
        let film = Recording::begin(&path, drawn(|t| match t {
            t if t < 3.0 => Look::New(Instant::now(), page(640, 360, 100, [30, 30, 200])),
            t if t < 4.0 => Look::Unseen(Instant::now(), "it is minimised".into()),
            t if t < 5.0 => Look::New(Instant::now(), page(640, 360, 300, [30, 30, 200])),
            _ => Look::Gone("it was closed".into()),
        }), Some(1.0)).unwrap();
        std::thread::sleep(Duration::from_millis(5600));
        let done = film.end().unwrap();
        println!("{done:?}");
        assert!((1.6..2.4).contains(&done.left_out), "{}", done.left_out);
        assert!((2.0..3.2).contains(&done.seconds), "{}", done.seconds);
        let [unseen] = &done.unseen[..] else { panic!("{:?}", done.unseen) };
        assert!((0.8..1.3).contains(&unseen.seconds) && unseen.at < 1.3 && unseen.why == "it is minimised");
        assert_eq!(done.over.as_deref(), Some("it was closed"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_was_recorded_can_be_played_when_it_ends_by_force() {
        let Some(dir) = folder("force") else { return };
        let path = dir.join("cut.mkv");
        let how = Encoder::find().unwrap();
        let mut writer = Writer::start(&path, how, (640, 360), RATE).unwrap();
        for n in 0..60 {
            writer.write(page(640, 360, n * 8, [200, 30, 30]).as_raw()).unwrap();
            std::thread::sleep(Duration::from_millis(66));
        }
        writer.child.kill().unwrap();
        writer.child.wait().unwrap();
        let count: u32 = told(&path)["streams"][0]["nb_read_frames"].as_str().and_then(|n| n.parse().ok()).unwrap_or(0);
        println!("{count} of 60 pictures can be played after it was ended by force ({how:?})");
        drop(writer);
        // The other ways of writing keep some back.
        assert!(count >= if how == Encoder::X264 { 45 } else { 1 }, "{count}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_film_of_a_large_window_keeps_up() {
        let Some(dir) = folder("large") else { return };
        let path = dir.join("large.mp4");
        let mut n = 0;
        let film = Recording::begin(&path, drawn(move |_| {
            n += 1;
            Look::New(Instant::now(), page(1920, 1080, n * 8 % 1800, [200, 30, 30]))
        }), None).unwrap();
        std::thread::sleep(Duration::from_secs(5));
        let begun = Instant::now();
        let done = film.end().unwrap();
        println!("1920x1080: {:.1} pictures a second, a film of {:.1} s, put together in {:?}", done.pace, done.seconds, begun.elapsed());
        assert!((4.5..7.5).contains(&done.seconds), "{}", done.seconds);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_caret_is_nothing_and_a_word_is_something() {
        let with = |w: u32| RgbImage::from_fn(1920, 1080, |x, y| if x < w && y < 18 { Rgb([0, 0, 0]) } else { Rgb([255, 255, 255]) });
        assert!(!changed(&with(0), &with(2)) && changed(&with(0), &with(40)));
        let small = shaped(&RgbImage::from_pixel(1000, 200, Rgb([9, 9, 9])), (500, 400));
        assert_eq!((small.get_pixel(250, 200)[0], small.get_pixel(250, 10)[0]), (9, 24));
        assert_eq!([rate((1920, 1080)), rate((2560, 1440)), rate((3840, 2160))], [15, 10, 5]);
        assert_eq!(to_rate(&[0.0, 1.0], 12_000), [0, 16_383, 32_767, 32_767]);
    }

    #[test]
    fn an_ffmpeg_is_used_with_what_it_has() {
        let list = " V....D mpeg4                MPEG-4 part 2\n V....D libopenh264          OpenH264 (codec h264)\n";
        assert_eq!(Encoder::among(list), Some(Encoder::Open));
        assert_eq!(Encoder::among(" V....D mpeg4   MPEG-4 part 2, not libx264\n"), Some(Encoder::Plain));
        assert_eq!(Encoder::among(" V..... = Video\n"), None);
    }
}
