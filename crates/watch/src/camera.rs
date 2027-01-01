//! The person's camera. Only for who has their word for it: whoever calls
//! [`open`] switches it on. It is off again as soon as what it gives is
//! dropped, also while it is still opening.

use crate::stream::{Look, Views};
use image::RgbImage;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
#[path = "camera_linux.rs"]
mod linux;
#[cfg(target_os = "macos")]
#[path = "camera_mac.rs"]
mod mac;
#[cfg(windows)]
#[path = "camera_win.rs"]
mod win;

/// With this alone a program that opens cameras has to call [`ask`] and end.
pub const ASKS: &str = "--ask-for-camera";

/// The system's own question to the person, where it has one. True: yes.
pub fn ask() -> bool {
    #[cfg(target_os = "macos")]
    return mac::asks();
    #[cfg(not(target_os = "macos"))]
    return true;
}

/// The first camera of this computer.
pub fn open() -> Result<Box<dyn Views>, String> {
    #[cfg(windows)]
    return Ok(Box::new(win::Camera::open()?));
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    return Ok(Box::new(linux::open()?));
    #[cfg(target_os = "macos")]
    return Ok(Box::new(mac::open()?));
    #[cfg(not(any(windows, target_os = "macos", all(target_os = "linux", target_pointer_width = "64"))))]
    return crate::stream::Film::open(&crate::stream::Place::Camera).map(|f| Box::new(f) as Box<dyn Views>);
}

const WAIT: Duration = Duration::from_millis(100);
/// As wide as the pictures of other sources.
const WIDE: u32 = 640;
/// So long a camera has to end by itself.
const ENDS: Duration = Duration::from_millis(400);

/// How well a size and a rate suit: the lower the better. About as wide as
/// wanted, and often enough that a wave is not missed.
fn unfit(w: u32, h: u32, a_second: u32) -> u32 {
    if w == 0 || h == 0 {
        return u32::MAX;
    }
    w.abs_diff(WIDE) + 200 * 24u32.saturating_sub(a_second) + if w < 320 { 5_000 } else { 0 }
}

/// A picture no larger than it is looked at.
fn fitting(image: RgbImage) -> RgbImage {
    let (w, h) = image.dimensions();
    if w <= WIDE + WIDE / 2 {
        return image;
    }
    image::imageops::thumbnail(&image, WIDE, (u64::from(h) * u64::from(WIDE) / u64::from(w)).max(1) as u32)
}

/// Where the thread of a camera puts its pictures.
struct Gives(SyncSender<(Instant, RgbImage)>);

impl Gives {
    /// For who is slow, pictures are let go, not kept. False: nobody wants
    /// more.
    fn give(&self, at: Instant, image: RgbImage) -> bool {
        !matches!(self.0.try_send((at, image)), Err(TrySendError::Disconnected(_)))
    }
}

/// The pictures of a camera that is read on a thread of its own.
struct Frames {
    pictures: Receiver<(Instant, RgbImage)>,
    stop: Arc<AtomicBool>,
    ended: Arc<Mutex<String>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Frames {
    /// Comes back at once: whether it opened is told by the first look.
    /// `reads` ends soon after its flag is set.
    fn start(reads: impl FnOnce(&Gives, &AtomicBool) -> Result<(), String> + Send + 'static) -> Result<Frames, String> {
        let (give, pictures) = sync_channel(4);
        let (stop, ended) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(String::new())));
        let (stops, says) = (stop.clone(), ended.clone());
        let thread = std::thread::Builder::new().name("watch-camera".into()).spawn(move || {
            let give = Gives(give);
            if let Err(why) = reads(&give, &stops) {
                *says.lock().unwrap_or_else(|p| p.into_inner()) = why;
            }
        });
        let thread = thread.map_err(|e| format!("The watching could not begin: {e}."))?;
        Ok(Frames { pictures, stop, ended, thread: Some(thread) })
    }
}

impl Views for Frames {
    fn next(&mut self) -> Look {
        match self.pictures.recv_timeout(WAIT) {
            // What has waited is old: the newest is what is there now.
            Ok(picture) => {
                let (at, image) = self.pictures.try_iter().last().unwrap_or(picture);
                Look::New(at, image)
            }
            Err(RecvTimeoutError::Timeout) => Look::Same(Instant::now()),
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
                Look::Gone(self.ended.lock().unwrap_or_else(|p| p.into_inner()).clone())
            }
        }
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let until = Instant::now() + ENDS;
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_near_enough_that_comes_often_is_taken() {
        let of = [(1920, 1080, 30), (640, 480, 30), (640, 480, 5), (176, 144, 30), (1280, 720, 10)];
        assert_eq!(of.iter().min_by_key(|(w, h, r)| unfit(*w, *h, *r)), Some(&(640, 480, 30)));
        assert_eq!(fitting(RgbImage::new(1920, 1080)).dimensions(), (640, 360));
    }

    #[test]
    fn who_is_slow_sees_what_is_there_now_and_the_end_is_told() {
        let mut frames = Frames::start(|give, stop| {
            for k in 0..200u8 {
                if stop.load(Ordering::SeqCst) || !give.give(Instant::now(), RgbImage::from_pixel(4, 4, image::Rgb([k; 3]))) {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err("it was unplugged".into())
        })
        .unwrap();
        let mut seen = Vec::new();
        let why = loop {
            match frames.next() {
                Look::New(_, image) => seen.push(image.get_pixel(0, 0).0[0]),
                Look::Gone(why) => break why,
                _ => {}
            }
        };
        assert_eq!(why, "it was unplugged");
        assert!(seen.windows(2).all(|p| p[0] < p[1]) && *seen.last().unwrap() > 190, "{seen:?}");
        // Dropped, it ends at once.
        let ended = Arc::new(AtomicBool::new(false));
        let ends = ended.clone();
        drop(Frames::start(move |_, stop| {
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            ends.store(true, Ordering::SeqCst);
            Ok(())
        }));
        assert!(ended.load(Ordering::SeqCst));
    }
}
