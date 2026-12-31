//! Pictures and sound that come at their own speed: a film as it would be
//! watched, a stream, a camera. An installed ffmpeg reads them, called
//! directly (no shell) and told what it may open; other ways to pictures
//! (a window, a system's own camera) are further [`Views`].

use crate::source::CONTAINERS;
use image::RgbImage;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What a source has at the moment.
pub enum Look {
    New(Instant, RgbImage),
    /// Looked, and it is as before, or nothing has come.
    Same(Instant),
    /// It cannot be seen now, and why: it may come back.
    Unseen(Instant, String),
    /// It is over, and why, where that is known.
    Gone(String),
}

/// Pictures of one thing, one after the other.
pub trait Views {
    /// Waits for the next, never longer than about a tenth of a second.
    fn next(&mut self) -> Look;
}

/// What can be watched as it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// A file from this second on.
    File(PathBuf, u32),
    /// The address of a stream.
    Address(String),
    /// The person's camera. Only for who has their word for it.
    Camera,
}

const WIDE: u32 = 640;
const WAIT: Duration = Duration::from_millis(100);
/// No picture of a source is larger than this.
const LARGEST: usize = 64 << 20;

impl Place {
    /// How ffmpeg is told to open it.
    fn opened(&self) -> Result<Vec<OsString>, String> {
        let words = |all: &[&str]| all.iter().map(OsString::from).collect::<Vec<_>>();
        Ok(match self {
            Place::File(path, from) => {
                let mut a = words(&["-protocol_whitelist", "file", "-format_whitelist", CONTAINERS, "-re"]);
                if *from > 0 {
                    a.extend(["-ss".into(), from.to_string().into()]);
                }
                let mut named = OsString::from("file:");
                named.push(path);
                a.extend(["-i".into(), named]);
                a
            }
            Place::Address(address) => {
                let known = ["http://", "https://", "rtsp://", "rtsps://", "rtmp://", "rtmps://", "srt://"];
                if !known.iter().any(|k| address.to_ascii_lowercase().starts_with(k)) {
                    return Err(format!("{address} is no address of a stream: http, https, rtsp, rtmp and srt can be opened."));
                }
                // A list of parts may name addresses, never files of this computer.
                let mut a = words(&["-protocol_whitelist", "http,https,tls,tcp,udp,rtp,srtp,rtsp,rtmp,rtmps,srt,crypto,data", "-rw_timeout", "15000000"]);
                if address.to_ascii_lowercase().starts_with("rtsp") {
                    a = words(&["-protocol_whitelist", "tls,tcp,udp,rtp,srtp,rtsp,crypto", "-rtsp_transport", "tcp"]);
                }
                a.extend(["-i".into(), address.into()]);
                a
            }
            Place::Camera if cfg!(target_os = "linux") => words(&["-f", "v4l2", "-framerate", "30", "-video_size", "640x480", "-i", "/dev/video0"]),
            Place::Camera if cfg!(target_os = "macos") => words(&["-f", "avfoundation", "-framerate", "30", "-video_size", "640x480", "-pixel_format", "uyvy422", "-i", "0:none"]),
            Place::Camera => return Err("The camera cannot be opened on this system yet.".into()),
        })
    }

    fn start(&self, out: &[&str]) -> Result<Running, String> {
        let mut command = ffmpeg();
        // Not `nobuffer`: that throws away what was read to know the film, and
        // with it the first whole picture. Nothing is seen until the next one
        // then, which may be many seconds later or never.
        command.args(["-nostdin", "-hide_banner", "-v", "error", "-max_alloc", "1073741824", "-max_pixels", "110000000", "-flags", "low_delay"]);
        command.args(self.opened()?).args(out).arg("pipe:1");
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "ffmpeg is not installed, and this needs it. A film that is open in a window can be watched without it: name the window.".to_string(),
            _ => not_started(&e, "this"),
        })?;
        let (from, err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        let (said, words) = last_words(err);
        Ok(Running { child, from: Some(from), said, words })
    }
}

/// An installed ffmpeg, to be told what to do.
pub(crate) fn ffmpeg() -> Command {
    let mut command = Command::new("ffmpeg");
    command.env_remove("FFREPORT");
    // Beside the app, which has no console, none is opened for it.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    command
}

pub(crate) fn not_started(e: &std::io::Error, what: &str) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => format!("ffmpeg is not installed, and {what} needs it."),
        _ => format!("ffmpeg could not be started: {e}."),
    }
}

/// The last thing a program says: why it ended, if it was not the end.
pub(crate) fn last_words(err: ChildStderr) -> (Arc<Mutex<String>>, Option<std::thread::JoinHandle<()>>) {
    let said = Arc::new(Mutex::new(String::new()));
    let kept = said.clone();
    let words = std::thread::Builder::new().name("watch-words".into()).spawn(move || {
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            let line: String = line.trim().chars().filter(|c| !c.is_control()).take(300).collect();
            if !line.is_empty() {
                *kept.lock().unwrap_or_else(|p| p.into_inner()) = line;
            }
        }
    });
    (said, words.ok())
}

/// An ffmpeg at work. It ends with this.
struct Running {
    child: Child,
    from: Option<ChildStdout>,
    said: Arc<Mutex<String>>,
    words: Option<std::thread::JoinHandle<()>>,
}

impl Running {
    /// How it ended: nothing where the end was the end.
    fn end(&mut self) -> String {
        let good = self.child.wait().is_ok_and(|s| s.success());
        if let Some(words) = self.words.take() {
            let _ = words.join();
        }
        if good { String::new() } else { self.said.lock().unwrap_or_else(|p| p.into_inner()).clone() }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The pictures of a [`Place`].
pub struct Film {
    running: Running,
    pictures: Receiver<(Instant, RgbImage)>,
}

impl Film {
    pub fn open(place: &Place) -> Result<Film, String> {
        let scale = format!("fps=15,scale='min({WIDE},iw)':-2");
        let scale = if *place == Place::Camera { scale.replace("fps=15,", "") } else { scale };
        let mut running = place.start(&["-map", "0:v:0", "-an", "-sn", "-dn", "-vf", &scale, "-f", "image2pipe", "-c:v", "ppm"])?;
        let from = running.from.take().expect("just started");
        // For who is slow, pictures are let go, not kept.
        let (give, pictures) = sync_channel(8);
        std::thread::Builder::new()
            .name("watch-film".into())
            .spawn(move || {
                let mut from = BufReader::with_capacity(1 << 20, from);
                while let Some(image) = ppm(&mut from) {
                    if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) = give.try_send((Instant::now(), image)) {
                        break;
                    }
                }
            })
            .map_err(|e| format!("The watching could not begin: {e}."))?;
        Ok(Film { running, pictures })
    }
}

impl Views for Film {
    fn next(&mut self) -> Look {
        match self.pictures.recv_timeout(WAIT) {
            Ok(mut picture) => {
                // What has waited is old: the newest is what is there now.
                while picture.0.elapsed() > 2 * WAIT {
                    match self.pictures.try_recv() {
                        Ok(newer) => picture = newer,
                        Err(_) => break,
                    }
                }
                Look::New(picture.0, picture.1)
            }
            Err(RecvTimeoutError::Timeout) => Look::Same(Instant::now()),
            Err(RecvTimeoutError::Disconnected) => Look::Gone(self.running.end()),
        }
    }
}

/// One picture of a row of them: `P6`, width, height, 255, then its bytes.
fn ppm(from: &mut impl BufRead) -> Option<RgbImage> {
    let mut word = || -> Option<String> {
        let mut out = String::new();
        loop {
            let mut byte = [0u8];
            from.read_exact(&mut byte).ok()?;
            match byte[0] {
                b' ' | b'\n' | b'\r' | b'\t' if out.is_empty() => {}
                b' ' | b'\n' | b'\r' | b'\t' => return Some(out),
                _ if out.len() > 10 => return None,
                other => out.push(char::from(other)),
            }
        }
    };
    if word()? != "P6" {
        return None;
    }
    let (w, h, most) = (word()?.parse::<u32>().ok()?, word()?.parse::<u32>().ok()?, word()?);
    let size = (w as usize).checked_mul(h as usize)?.checked_mul(3)?;
    if most != "255" || size == 0 || size > LARGEST {
        return None;
    }
    let mut bytes = vec![0; size];
    from.read_exact(&mut bytes).ok()?;
    RgbImage::from_raw(w, h, bytes)
}

/// The sound of a [`Place`], as interleaved samples at its own speed.
pub struct Tone {
    running: Running,
    from: ChildStdout,
}

impl Tone {
    pub fn open(place: &Place, rate: u32, channels: usize) -> Result<Tone, String> {
        let (rate, channels) = (rate.to_string(), channels.to_string());
        let mut running = place.start(&["-map", "0:a:0", "-vn", "-sn", "-dn", "-ac", &channels, "-ar", &rate, "-f", "f32le", "-c:a", "pcm_f32le"])?;
        let from = running.from.take().expect("just started");
        Ok(Tone { running, from })
    }

    /// Waits for what comes next; an error is the end.
    pub fn read(&mut self) -> Result<Vec<f32>, String> {
        let mut bytes = vec![0u8; 16 << 10];
        let mut have = 0;
        loop {
            match self.from.read(&mut bytes[have..]) {
                Ok(0) => {
                    let why = self.running.end();
                    return Err(if why.is_empty() { "it is over".into() } else { why });
                }
                Ok(n) => have += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            }
            // Whole samples of both sides only.
            if have % 8 == 0 {
                return Ok(bytes[..have].chunks_exact(4).map(|s| f32::from_le_bytes([s[0], s[1], s[2], s[3]])).collect());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_read_one_after_the_other_and_nothing_else_is() {
        let mut row = b"P6\n2 1\n255\n\x01\x02\x03\x04\x05\x06P6 1 1 255 \n\x0b\x0c".to_vec();
        let mut from = std::io::Cursor::new(row.clone());
        assert_eq!(ppm(&mut from).unwrap().into_raw(), [1, 2, 3, 4, 5, 6]);
        // The one space after 255 ends the head: the line end is a color.
        assert_eq!(ppm(&mut from).unwrap().into_raw(), [10, 11, 12]);
        assert!(ppm(&mut from).is_none());
        row.truncate(14);
        assert!(ppm(&mut std::io::Cursor::new(row)).is_none(), "half a picture is none");
        assert!(ppm(&mut std::io::Cursor::new(b"P6 99999 99999 255 ".to_vec())).is_none());
    }

    #[test]
    fn a_stream_is_an_address_and_never_a_file_of_this_computer() {
        for no in ["file:///etc/passwd", "/etc/passwd", "concat:a|b", "-i"] {
            assert!(Place::Address(no.into()).opened().is_err(), "{no}");
        }
        for yes in ["https://live.example/x.m3u8", "rtsp://cam.example/1"] {
            let all = Place::Address(yes.into()).opened().unwrap();
            let at = all.iter().position(|a| a == "-protocol_whitelist").unwrap();
            assert!(!all[at + 1].to_string_lossy().split(',').any(|p| p == "file"), "{yes}");
        }
    }

    /// Films as they are found: one whole picture at the beginning, and each
    /// other one told by those before and after it.
    #[test]
    fn a_film_with_one_whole_picture_is_seen_from_its_beginning() {
        let path = std::env::temp_dir().join(format!("meccha-whole-{}.mp4", std::process::id()));
        let made = Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=15:duration=3", "-c:v", "libx264", "-bf", "3", "-g", "300"]).arg(&path).stdin(Stdio::null()).status();
        if !made.is_ok_and(|s| s.success()) {
            assert!(std::env::var_os("MECCHA_HAS_FFMPEG").is_none(), "ffmpeg could not make the film");
            println!("skipped: no ffmpeg here");
            return;
        }
        let begun = Instant::now();
        let mut film = Film::open(&Place::File(path.clone(), 0)).unwrap();
        let mut count = 0;
        let why = loop {
            match film.next() {
                Look::New(..) => {
                    count += 1;
                    if count == 1 {
                        println!("the first picture came after {:?}", begun.elapsed());
                        assert!(begun.elapsed().as_secs_f64() < 2.5);
                    }
                }
                Look::Gone(why) => break why,
                _ => assert!(begun.elapsed().as_secs() < 20, "{count} pictures"),
            }
        };
        let _ = std::fs::remove_file(&path);
        assert!(why.is_empty() && count > 35, "{why} {count}");
    }

    /// Where ffmpeg is installed: a film it draws itself is watched at its
    /// own speed, with its sound, to its end.
    #[test]
    fn a_film_runs_at_its_own_speed_and_ends() {
        let dir = std::env::temp_dir().join(format!("meccha-along-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("film.mkv");
        let made = Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=25:duration=2", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-c:v", "mpeg4", "-c:a", "pcm_s16le", "-shortest"]).arg(&path).stdin(Stdio::null()).status();
        if !made.is_ok_and(|s| s.success()) {
            println!("skipped: no ffmpeg here");
            return;
        }
        let place = Place::File(path.clone(), 0);
        let mut tone = Tone::open(&place, 16_000, 2).unwrap();
        let ears = std::thread::spawn(move || {
            let mut all = Vec::new();
            while let Ok(more) = tone.read() {
                all.extend(more);
            }
            all
        });
        let begun = Instant::now();
        let mut film = Film::open(&place).unwrap();
        let (mut count, mut size) = (0, (0, 0));
        let why = loop {
            match film.next() {
                Look::New(_, image) => (count, size) = (count + 1, image.dimensions()),
                Look::Gone(why) => break why,
                _ => assert!(begun.elapsed() < Duration::from_secs(20)),
            }
        };
        let took = begun.elapsed().as_secs_f64();
        assert!(why.is_empty(), "{why}");
        assert!(size == (320, 180) && (24..=32).contains(&count) && took > 1.2, "{size:?} {count} {took}");
        let sound = ears.join().unwrap();
        assert!((sound.len() as f64 / 32_000.0 - 2.0).abs() < 0.1 && sound.iter().any(|s| s.abs() > 0.05), "{}", sound.len());
        let gone = Place::File(dir.join("none.mkv"), 0);
        let Look::Gone(why) = Film::open(&gone).map(|mut f| loop { if let l @ Look::Gone(_) = f.next() { break l } }).unwrap() else { unreachable!() };
        assert!(!why.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
