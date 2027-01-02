//! A film of what is there: the pictures of any [`Views`] are written as they
//! come, with chapters and, where somebody speaks, their sentences.
//!
//! The film has a clock of its own. It stands still while nothing can be seen
//! and, after a moment, while nothing changes: whoever shows something thinks
//! in between. It goes on with the last picture where a sentence takes longer
//! than what is shown. What is done is seen while it is spoken of: the hands are
//! quicker than an eye, so it waits, in the film, until the sentence has begun
//! to say what it is about and the pointer has gone there. A chapter can be shown close, and with marks on it.
//!
//! What it shows can change at any moment ([`Recording::shows`]): the new source
//! is opened beside the film, and takes over with its first picture. Several
//! can be seen at once, side by side ([`beside`]).
//! What the computer plays can be in it as well ([`heard`]).
//! An installed ffmpeg writes it, called directly, first
//! into a file that can be played also when it breaks off in the middle.

pub mod heard;

use crate::stream::{ffmpeg, last_words, not_started, Look, Views};
use crate::source::Source;
use image::{imageops, Rgb, RgbImage};
use heard::{Hearing, OpensSound, Sound, HEARD};
pub use meccha_pixels::mark::{Mark, Place};
use meccha_pixels::ink::Ink;
use meccha_pixels::mark::{strip, Plan};
use std::collections::VecDeque;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Pictures in a second of the film, and at least. A source gives fewer; the
/// last one stays until the next.
const RATE: u32 = 30;
const RATE_LEAST: u32 = 10;
/// So many points of a picture are written that often. Larger ones come more
/// seldom, or a slow computer would fall behind what happens.
const POINTS: u64 = 2_500_000;
/// How long a standstill lasts in the film, if nobody says otherwise.
pub const STILL: f64 = 2.0;
/// How long a source may take until its first picture.
const FIRST: Duration = Duration::from_secs(15);
/// Samples in a second of the sound.
const SOUND: u32 = 24_000;
/// So much of a sentence is heard before what it speaks of begins.
const LEADS: f64 = 1.5;
/// Between two sentences.
const BREATH: f64 = 0.3;
/// The film ends no sooner than this after its last picture came.
const LAST: f64 = 0.5;
/// How long the ring of a press is seen, and how much of that before
/// anything comes of it.
const RING_FOR: f64 = 0.6;
const RING_BEFORE: f64 = 0.25;
/// The pointer takes this long to a place beside it, and this much longer to
/// the other end of the picture.
const GOES: f64 = 0.3;
const GOES_FAR: f64 = 0.5;
/// What came of an action is seen at least this long.
const RESULT: f64 = 1.5;
/// And this long before the next thing is done, however fast the hands are.
const SEEN: f64 = 1.0;
/// What goes on changing for so long, and so many times a second, moves by
/// itself: nobody waits there for what came of a press.
const MOVES_FOR: f64 = 3.0;
const MOVES: f64 = 6.0;
/// A page full of something new stands this much longer before the rest of
/// its standstill is left out, one with less as much less.
const READS: f64 = 3.0;
/// Something new after so long without is a page to read and no movement.
const STOOD: f64 = 0.4;
/// A page may come in parts for so long and is still one.
const COMES: f64 = 2.0;
/// What changed by it lights up for so long.
const LIT: f64 = 1.0;
/// Going close and back, and what the eye needs then before something happens.
const CLOSER: f64 = 0.7;
const LOOKS: f64 = 0.4;
const READS_MARKS: f64 = 1.2;
/// A picture is shown so many times as large, and no more: it has no more
/// points than it has.
const CLOSEST: f32 = 3.0;
/// And so many points across are always shown: what is around a place tells
/// where it is.
const ACROSS: f32 = 440.0;
/// What is smaller than the film is shown larger until it fills it, but not
/// more than so many times: then it is no longer sharp.
const LARGER: f32 = 2.0;
/// And where it would be hardly larger, it stays point for point as it is.
const AS_IT_IS: f32 = 0.92;
/// Less than this is no going close, only a restless picture: then all of it
/// stays to be seen.
const CLOSE: f32 = 1.25;
/// Pictures that wait to be looked at. The hands may be quicker for a moment.
const WAITING: usize = 6;
/// Bytes of pictures that wait to be written.
const AHEAD: usize = 256 << 20;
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

/// What a chapter is called and how it is shown.
#[derive(Clone, Debug, Default)]
pub struct Step {
    pub title: String,
    /// Spoken from its beginning on: samples of one side, and how many a second.
    pub sound: Option<(u32, Vec<f32>)>,
    /// Seconds it is to be seen at least.
    pub least: f64,
    /// Shown close until the next chapter, with what names it.
    pub close: Option<Place>,
    /// Where several lie side by side, the one that place is in: it is shown
    /// close within that one.
    pub one: Option<Place>,
    /// That is the place of a whole control: only what is seen of it is meant.
    pub snug: bool,
    /// Drawn on the picture until the next chapter.
    pub marks: Vec<Mark>,
    /// The size of the picture the places are said in; without it they are
    /// said in points of the film.
    pub seen: Option<(u32, u32)>,
}

/// How a chapter began.
#[derive(Clone, Debug, PartialEq)]
pub struct Begun {
    /// Seconds from the beginning of the film.
    pub at: f64,
    /// So many times as large as it is.
    pub times: f32,
    /// Why its title does not stand under the picture.
    pub uncaptioned: Option<String>,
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
    /// When something was pressed beside what was shown close.
    pub outside: Vec<f64>,
    /// The source ended by itself, and why.
    pub over: Option<String>,
    /// Pictures the source gave in a second.
    pub pace: f64,
    /// Whether browsers play it: some ffmpegs cannot write such a film.
    pub in_browsers: bool,
    /// What the computer played, where that was asked for.
    pub sound: Option<Sound>,
}

enum Order {
    /// Another look at what is filmed, or at something else; with a chapter of
    /// its own, or in the middle of one.
    Shows { step: Step, of: Option<Box<Looking>>, chapter: bool, tell: Sender<Result<Begun, String>> },
    Pointer { x: i32, y: i32, pressed: bool },
    /// Something is about to be done, by other hands than the desktop's.
    Acts,
    End,
}

/// What the source had, and when that was known.
struct Seen {
    until: Instant,
    look: Look,
}

/// Looks on a thread of its own: writing the film takes nothing away from it.
fn looks(opens: Opens, to: &SyncSender<Result<Seen, String>>) {
    let mut views = match opens() {
        Ok(views) => views,
        Err(why) => {
            let _ = to.send(Err(why));
            return;
        }
    };
    loop {
        let look = views.next();
        let over = matches!(look, Look::Gone(_));
        if to.send(Ok(Seen { until: Instant::now(), look })).is_err() || over {
            return;
        }
    }
}

/// A source that gives pictures already.
pub struct Looking {
    seen: Receiver<Result<Seen, String>>,
    thread: JoinHandle<()>,
    /// When the first picture came.
    clock: Instant,
    image: RgbImage,
}

impl Looking {
    fn begin(opens: Opens, given_up: impl Fn() -> bool) -> Result<Looking, String> {
        let (give, seen) = sync_channel(WAITING);
        let thread = std::thread::Builder::new().name("record-looks".into()).spawn(move || looks(opens, &give)).map_err(|e| format!("It cannot be looked at: {e}."))?;
        let (clock, image) = first(&seen, given_up)?;
        Ok(Looking { seen, thread, clock, image })
    }

    /// Opens a source and waits for its first picture.
    pub fn at(opens: Opens) -> Result<Looking, String> {
        let until = Instant::now() + FIRST;
        Looking::begin(opens, || Instant::now() > until).map_err(|why| if why.is_empty() { format!("No picture came within {} seconds.", FIRST.as_secs()) } else { why })
    }

    pub fn size(&self) -> (u32, u32) {
        self.image.dimensions()
    }

    /// Goes on to the newest picture that has come; gives why there will be
    /// no more, where that is so.
    fn newest(&mut self) -> Option<String> {
        loop {
            match self.seen.try_recv() {
                Ok(Ok(Seen { look: Look::New(_, image), .. })) => self.image = image,
                Ok(Ok(Seen { look: Look::Gone(why), .. })) => return Some(why),
                Ok(Ok(_)) => {}
                Ok(Err(why)) => return Some(why),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return Some(String::new()),
            }
        }
    }
}

/// Between two sources that are shown at once.
const GAP: u32 = 12;
/// A film that begins with several is no larger than this.
const SEVERAL: (u32, u32) = (2560, 1440);

/// Where each of several pictures is in the one that is made of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lies {
    pub size: (u32, u32),
    /// One that is gone has no size.
    pub places: Vec<Place>,
    /// So many times as large as they are: never more than once.
    pub times: f32,
}

/// Several sources as one: each whole, in its own shape and no larger than it
/// is, side by side unless one under the other leaves them larger. `within`:
/// the size of the film. The others stay when one is gone.
pub fn beside(all: Vec<(String, Opens)>, within: Option<(u32, u32)>) -> (Opens, Arc<Mutex<Lies>>) {
    let lies: Arc<Mutex<Lies>> = Arc::default();
    let tells = lies.clone();
    let opens: Opens = Box::new(move || {
        let mut ones = Vec::new();
        for (name, opens) in all {
            let Looking { seen, clock, image, .. } = Looking::at(opens).map_err(|why| format!("{name}: {why}"))?;
            ones.push(One { seen, image, small: None, at: clock, unseen: None, gone: None });
        }
        let mut several = Several { ones, within: within.unwrap_or(SEVERAL), lies: tells, first: true };
        several.lay();
        Ok(Box::new(several) as Box<dyn Views>)
    });
    (opens, lies)
}

struct One {
    seen: Receiver<Result<Seen, String>>,
    image: RgbImage,
    /// The same in the size it is shown in.
    small: Option<RgbImage>,
    at: Instant,
    unseen: Option<String>,
    gone: Option<String>,
}

struct Several {
    ones: Vec<One>,
    within: (u32, u32),
    lies: Arc<Mutex<Lies>>,
    first: bool,
}

impl Several {
    /// Puts them together, and tells where each one is.
    fn lay(&mut self) -> RgbImage {
        let there: Vec<(u32, u32)> = self.ones.iter().filter(|one| one.gone.is_none()).map(|one| one.image.dimensions()).collect();
        let (size, mut places, times) = rows(&there, self.within);
        let mut out = RgbImage::from_pixel(size.0, size.1, EDGE);
        let mut lies = Lies { size, places: Vec::new(), times };
        for one in &mut self.ones {
            if one.gone.is_some() {
                lies.places.push(Place::new(0.0, 0.0, 0.0, 0.0));
                continue;
            }
            let at = places.remove(0);
            let is = (at.w as u32, at.h as u32);
            if one.small.as_ref().is_none_or(|small| small.dimensions() != is) {
                one.small = Some(if one.image.dimensions() == is { one.image.clone() } else { imageops::resize(&one.image, is.0, is.1, imageops::FilterType::Triangle) });
            }
            if let Some(small) = &one.small {
                imageops::replace(&mut out, small, at.x as i64, at.y as i64);
            }
            lies.places.push(at);
        }
        *self.lies.lock().unwrap_or_else(|p| p.into_inner()) = lies;
        out
    }
}

impl Views for Several {
    fn next(&mut self) -> Look {
        /// Between two pictures: as often as a film takes one.
        const APART: Duration = Duration::from_millis(33);
        std::thread::sleep(APART);
        let mut new = std::mem::take(&mut self.first);
        for one in self.ones.iter_mut().filter(|one| one.gone.is_none()) {
            loop {
                let look = match one.seen.try_recv() {
                    Ok(Ok(seen)) => seen.look,
                    Ok(Err(why)) => Look::Gone(why),
                    Err(TryRecvError::Disconnected) => Look::Gone(String::new()),
                    Err(TryRecvError::Empty) => break,
                };
                match look {
                    Look::New(at, image) => {
                        (one.at, one.unseen, new) = (at, None, true);
                        (one.image, one.small) = (image, None);
                    }
                    Look::Same(at) => one.at = at,
                    Look::Unseen(at, why) => (one.at, one.unseen) = (at, Some(why)),
                    Look::Gone(why) => {
                        (one.gone, new) = (Some(why), true);
                        break;
                    }
                }
            }
        }
        // As old as the oldest in it.
        let Some(at) = self.ones.iter().filter(|one| one.gone.is_none()).map(|one| one.at).min() else {
            return Look::Gone(self.ones.iter_mut().find_map(|one| one.gone.take()).unwrap_or_default());
        };
        if let Some(why) = self.ones.iter().filter(|one| one.gone.is_none()).map(|one| one.unseen.clone()).collect::<Option<Vec<_>>>().and_then(|all| all.into_iter().next()) {
            return Look::Unseen(at, why);
        }
        if new { Look::New(at, self.lay()) } else { Look::Same(at) }
    }
}

/// How pictures of these sizes are laid so that they are largest: the size of
/// all together, the place of each, and how many times as large they are.
fn rows(sizes: &[(u32, u32)], (w, h): (u32, u32)) -> ((u32, u32), Vec<Place>, f32) {
    let count = sizes.len().max(1);
    let gaps = |n: usize| GAP * (n as u32 - 1);
    let laid = |across: usize| {
        let down = count.div_ceil(across);
        let most = |side: &dyn Fn(usize, (u32, u32)) -> Option<u32>| sizes.iter().enumerate().filter_map(|(n, size)| side(n, *size)).max().unwrap_or(1);
        let wide: Vec<u32> = (0..across).map(|c| most(&|n, s| (n % across == c).then_some(s.0))).collect();
        let high: Vec<u32> = (0..down).map(|r| most(&|n, s| (n / across == r).then_some(s.1))).collect();
        let part = |all: u32, gaps: u32, of: &[u32]| all.saturating_sub(gaps).max(1) as f32 / of.iter().sum::<u32>().max(1) as f32;
        (part(w, gaps(across), &wide).min(part(h, gaps(down), &high)).min(1.0), wide, high)
    };
    // Of two that are as good the wider one.
    let (part, wide, high) = (1..=count).map(laid).max_by(|a, b| a.0.total_cmp(&b.0)).expect("one at least");
    let small = |v: u32| ((v as f32 * part) as u32).max(1);
    let begins = |of: &[u32], n: usize| of[..n].iter().map(|v| small(*v) + GAP).sum::<u32>();
    let places = sizes.iter().enumerate().map(|(n, (w, h))| {
        let (c, r) = (n % wide.len(), n / wide.len());
        let (w, h) = (small(*w), small(*h));
        let middle = |cell: u32, is: u32| (small(cell) - is) / 2;
        Place::new((begins(&wide, c) + middle(wide[c], w)) as f32, (begins(&high, r) + middle(high[r], h)) as f32, w as f32, h as f32)
    }).collect();
    ((begins(&wide, wide.len()) - GAP, begins(&high, high.len()) - GAP), places, part)
}

/// A film that is being made. Dropped without [`Recording::end`], it is
/// finished all the same.
pub struct Recording {
    orders: Sender<(Instant, Order)>,
    thread: Option<JoinHandle<Result<Done, String>>>,
    size: (u32, u32),
    picture: (u32, u32),
    unheard: Option<String>,
}

impl Recording {
    /// Begins a new film at `path`, which ends in .mp4 and is not there yet.
    /// `still`: how many seconds of a standstill are shown; `None`: all, and
    /// nothing is put in either. `captions`: a strip under the picture says
    /// the title. Returns with the first picture.
    /// As large as the first picture.
    pub fn begin(path: &Path, opens: Opens, still: Option<f64>, captions: bool) -> Result<Recording, String> {
        Recording::begin_in((0, 0), path, opens, None, still, captions)
    }

    /// The same, and at least as large as `room`: what comes after the first
    /// picture may be larger than that. `hears`: what the computer plays is in
    /// it, too, under what is spoken.
    pub fn begin_in(room: (u32, u32), path: &Path, opens: Opens, hears: Option<OpensSound>, still: Option<f64>, captions: bool) -> Result<Recording, String> {
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) {
            return Err(format!("{} must end in .mp4: that is what is written.", path.display()));
        }
        // Also what is left of one that broke off.
        if let Some(there) = [path.to_path_buf(), part(path, "mkv"), part(path, "mp4")].iter().find(|p| p.exists()) {
            return Err(format!("There is a {} already, and it is left as it is. Give this one a name of its own, and keep the earlier one until this one is seen to be better.", there.display()));
        }
        if let Some(folder) = path.parent().filter(|f| !f.as_os_str().is_empty()) {
            std::fs::create_dir_all(folder).map_err(|e| format!("The folder {} cannot be made: {e}.", folder.display()))?;
        }
        let how = Encoder::find()?;
        // Before the first picture, so that nothing of it is missing.
        let hearing = hears.map(|hears| Hearing::begin(part(path, "heard"), hears));
        let unheard = hearing.as_ref().and_then(Hearing::silent);
        let (orders, given) = channel();
        let (ready, begun) = channel();
        let given_up = Arc::new(AtomicBool::new(false));
        let (to, gone) = (path.to_path_buf(), given_up.clone());
        let thread = std::thread::Builder::new()
            .name("record".into())
            .spawn(move || {
                let looking = match Looking::begin(opens, || gone.load(Ordering::SeqCst)) {
                    Ok(looking) => looking,
                    Err(why) => {
                        let _ = ready.send(Err(why));
                        return Err(String::new());
                    }
                };
                let mut threads = Vec::new();
                let done = match Making::new(&to, how, &looking.image, room, still, captions) {
                    Ok(making) => {
                        let making = Making { hearing, ..making };
                        if ready.send(Ok((making.whole(), making.size))).is_err() || gone.load(Ordering::SeqCst) {
                            making.throw_away();
                            Err(String::new())
                        } else {
                            makes(looking, making, &given, &mut threads)
                        }
                    }
                    Err(why) => {
                        let _ = ready.send(Err(why));
                        Err(String::new())
                    }
                };
                // Its sources are closed when the film is there.
                for looking in threads {
                    let _ = looking.join();
                }
                done
            })
            .map_err(|e| format!("The recording could not begin: {e}."))?;
        match begun.recv_timeout(FIRST) {
            Ok(Ok((size, picture))) => Ok(Recording { orders, thread: Some(thread), size, picture, unheard }),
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

    /// The same without the strip under the picture.
    pub fn picture(&self) -> (u32, u32) {
        self.picture
    }

    /// Why what the computer plays was not to be heard when it began.
    pub fn unheard(&self) -> Option<&str> {
        self.unheard.as_deref()
    }

    /// A new chapter begins, after the sentence of the one before. Where a
    /// place or a mark cannot be shown, nothing begins and it is said why.
    pub fn chapter(&self, step: Step) -> Result<Begun, String> {
        self.shows(step, None, true)
    }

    /// From now on the film shows `of`, or what it showed, as `step` says: with
    /// a new chapter, or in the middle of the one that is. Then its sentence
    /// goes on, and only what came of the last action is seen first. The film
    /// keeps its size. Where it cannot be shown so, nothing changes.
    pub fn shows(&self, step: Step, of: Option<Looking>, chapter: bool) -> Result<Begun, String> {
        let gone = |_| "The recording has ended.".to_string();
        let (tell, told) = channel();
        self.gives(Order::Shows { step, of: of.map(Box::new), chapter, tell }).map_err(gone)?;
        told.recv().map_err(|_| gone(()))?
    }

    fn gives(&self, order: Order) -> Result<(), ()> {
        self.orders.send((Instant::now(), order)).map_err(drop)
    }

    /// The pointer goes there now, in points of the source's picture, or is
    /// there and presses. Told before anything comes of it. It does not wait.
    pub fn pointer(&self, x: i32, y: i32, pressed: bool) {
        let _ = self.gives(Order::Pointer { x, y, pressed });
    }

    /// Something is about to be done whose pointer the source shows itself.
    pub fn acts(&self) {
        let _ = self.gives(Order::Acts);
    }

    /// Ends it and puts the film together.
    pub fn end(mut self) -> Result<Done, String> {
        let _ = self.gives(Order::End);
        let thread = self.thread.take().expect("ended once");
        thread.join().unwrap_or_else(|_| Err("The recording broke off.".into()))
    }
}

/// Waits for a first picture.
fn first(seen: &Receiver<Result<Seen, String>>, given_up: impl Fn() -> bool) -> Result<(Instant, RgbImage), String> {
    loop {
        match seen.recv_timeout(Duration::from_millis(100)) {
            Ok(Ok(Seen { until, look })) => match look {
                Look::New(_, image) => return Ok((until, image)),
                Look::Unseen(_, why) => return Err(format!("It cannot be seen now: {why}.")),
                Look::Gone(why) => return Err(if why.is_empty() { "There is nothing to see.".into() } else { format!("There is nothing to see: {why}.") }),
                Look::Same(_) => {}
            },
            Ok(Err(why)) => return Err(why),
            Err(RecvTimeoutError::Disconnected) => return Err("There is nothing to see.".into()),
            Err(RecvTimeoutError::Timeout) => {}
        }
        if given_up() {
            return Err(String::new());
        }
    }
}

/// From the first picture to the finished film. What was seen and what was
/// called for are put together by when each was. `threads`: those that look.
fn makes(looking: Looking, mut film: Making, orders: &Receiver<(Instant, Order)>, threads: &mut Vec<JoinHandle<()>>) -> Result<Done, String> {
    let Looking { mut seen, thread, mut clock, .. } = looking;
    threads.push(thread);
    let mut waiting: VecDeque<(Instant, Order)> = VecDeque::new();
    let (mut over, mut left) = (None, false);
    loop {
        // Once the source has ended only words can still come.
        let now = if over.is_some() {
            match orders.recv_timeout(Duration::from_secs(3600)) {
                Ok(order) => waiting.push_back(order),
                Err(why) => left = why == RecvTimeoutError::Disconnected,
            }
            None
        } else {
            Some(match seen.recv() {
                Ok(Ok(now)) => now,
                _ => Seen { until: Instant::now(), look: Look::Gone(String::new()) },
            })
        };
        loop {
            match orders.try_recv() {
                Ok(order) => waiting.push_back(order),
                Err(why) => {
                    left |= why == TryRecvError::Disconnected;
                    break;
                }
            }
        }
        let mut since = None;
        if let Some(Seen { until, look }) = now {
            let passed = until.saturating_duration_since(clock).as_secs_f64();
            (clock, film.until) = (until, until);
            // What was there until now belongs to the time until now.
            let mut went = match &look {
                Look::Unseen(_, why) => {
                    film.unseen(passed, why);
                    Ok(())
                }
                _ => film.goes_on(passed),
            };
            // The hands were on their way before this could be seen.
            while went.is_ok() && waiting.front().is_some_and(|(when, order)| *when <= until && matches!(order, Order::Pointer { .. } | Order::Acts)) {
                went = match waiting.pop_front() {
                    Some((_, Order::Pointer { x, y, pressed })) => film.points(x, y, pressed),
                    _ => film.waits(),
                };
            }
            if let Err(why) = went {
                return Err(film.broke(why));
            }
            since = match look {
                Look::New(at, image) => {
                    film.shows(image);
                    Some(at)
                }
                Look::Same(at) => Some(at),
                Look::Unseen(..) => Some(until),
                Look::Gone(why) => {
                    over = Some(why);
                    None
                }
            };
        }
        // What was done before it was called for is seen before it, too: a
        // chapter begins with a picture that is no older than the call.
        while waiting.front().is_some_and(|(when, _)| over.is_some() || left || since.is_some_and(|at| *when <= at)) {
            let went = match waiting.pop_front() {
                Some((_, Order::Shows { step, of, chapter, tell })) => {
                    let mut ended = None;
                    let new = of.map(|of| {
                        let mut of = *of;
                        ended = of.newest();
                        (Now::of(std::mem::replace(&mut of.image, RgbImage::new(0, 0)), film.size), of, Instant::now())
                    });
                    let shows = match film.fits(&step, new.as_ref().map_or(&film.now, |(now, ..)| now)) {
                        Ok(shows) => shows,
                        // Only this does not begin.
                        Err(why) => {
                            let _ = tell.send(Err(why));
                            continue;
                        }
                    };
                    let now = new.map(|(now, of, at)| {
                        // The one before is closed with the end of its channel.
                        threads.push(of.thread);
                        (seen, clock, over) = (of.seen, at, ended);
                        now
                    });
                    let begun = if chapter { film.chapter(step, shows, now) } else { film.turns(shows, now) };
                    let _ = tell.send(begun.clone());
                    begun.map(drop)
                }
                Some((_, Order::Pointer { x, y, pressed })) => film.points(x, y, pressed),
                Some((_, Order::Acts)) => film.waits(),
                Some((_, Order::End)) | None => return film.finish(over),
            };
            if let Err(why) = went {
                return Err(film.broke(why));
            }
        }
        if left {
            return film.finish(over);
        }
    }
}

/// The film as far as it is made.
struct Making {
    path: PathBuf,
    /// Of the picture, without the strip under it.
    size: (u32, u32),
    strip: Option<Arc<RgbImage>>,
    rate: u32,
    how: Encoder,
    writer: Pen,
    still: Option<f64>,
    now: Now,
    view: Close,
    marks: Option<Laid>,
    /// The picture as it is written, until something in it is another.
    ready: Option<Arc<RgbImage>>,
    pointer: Option<Pointer>,
    /// The last one with the pointer in it, for as long as both are the same.
    pointed: Option<Pointed>,
    /// How it was before the hands did something, and when that was.
    before: Option<(RgbImage, f64)>,
    lit: Option<Lit>,
    /// How it was when something changed last.
    mark: RgbImage,
    still_for: f64,
    /// Since something else was seen, whatever was done meanwhile.
    stood: f64,
    /// What was seen before the last standstill ended, and when it did.
    new_since: Option<(RgbImage, f64)>,
    /// Something was done, and when what came of it changed last.
    acted: bool,
    came: Option<f64>,
    run: Run,
    /// Pictures written, and time that is not one yet.
    written: u64,
    credit: f64,
    chapters: Vec<Chapter>,
    /// The sentences, each with the sample it begins at.
    spoken: Vec<(u64, Vec<i16>)>,
    hearing: Option<Hearing>,
    /// Up to when what was there is dealt with.
    until: Instant,
    /// A standstill is being left out.
    rests: bool,
    /// When the last chapter has had its time.
    speaks_until: f64,
    /// Before this nothing is done in it.
    acts_from: f64,
    /// Until then what came of an action, or a new source, is to be seen.
    seen_until: f64,
    left_out: f64,
    held: f64,
    unseen: Vec<Unseen>,
    outside: Vec<f64>,
    seen_for: f64,
    pictures: u64,
}

/// Changes that follow each other, in seconds of what was seen.
#[derive(Default)]
struct Run {
    since: f64,
    last: f64,
    times: u32,
}

/// Where the pointer is, and its ring.
type Points = ((f32, f32), Option<(f32, f32)>);

struct Pointed {
    of: Arc<RgbImage>,
    is: Points,
    with: Arc<RgbImage>,
}

impl Making {
    fn new(path: &Path, how: Encoder, first: &RgbImage, room: (u32, u32), still: Option<f64>, captions: bool) -> Result<Making, String> {
        // The usual way of a film to keep its colors wants even sides.
        let even = |side: u32| (side & !1).max(16);
        let size = (even(first.width().max(room.0)), even(first.height().max(room.1)));
        let strip = if captions { Some(Arc::new(strip("", size.0, even(size.1 / 11).max(48))?)) } else { None };
        let whole = (size.0, size.1 + strip.as_ref().map_or(0, |strip| strip.height()));
        let rate = rate(whole);
        let writer = Pen::begins(Writer::start(&part(path, "mkv"), how, whole, rate)?)?;
        let now = Now::of(first.clone(), size);
        Ok(Making {
            path: path.to_path_buf(), size, strip, rate, how, writer, still, view: Close::rests(now.came, size), marks: None, ready: None, pointer: None, pointed: None, before: None, lit: None, acted: false, came: None, run: Run::default(),
            mark: now.image.clone(), now, still_for: 0.0, stood: 0.0, new_since: None, written: 0, credit: 0.0, chapters: Vec::new(), spoken: Vec::new(), hearing: None, until: Instant::now(), rests: false,
            speaks_until: 0.0, acts_from: 0.0, seen_until: 0.0, left_out: 0.0, held: 0.0, unseen: Vec::new(), outside: Vec::new(), seen_for: 0.0, pictures: 1,
        })
    }

    /// How large the film is.
    fn whole(&self) -> (u32, u32) {
        (self.size.0, self.size.1 + self.strip.as_ref().map_or(0, |strip| strip.height()))
    }

    /// The seconds the film has so far.
    fn at(&self) -> f64 {
        self.written as f64 / f64::from(self.rate)
    }

    fn writes(&mut self, pictures: u64) -> Result<(), String> {
        for _ in 0..pictures {
            let at = self.at();
            let moves = at < self.view.until;
            let light = self.lit.as_ref().map_or(0.0, |lit| lit.strength(at));
            let picture = match self.ready.take() {
                Some(ready) => ready,
                None => Arc::new(self.drawn(at, moves, light)),
            };
            let with = match &self.pointer {
                Some(pointer) => {
                    let is = pointer.is(at);
                    if self.pointed.as_ref().is_none_or(|p| p.is != is || !Arc::ptr_eq(&p.of, &picture)) {
                        let mut with = (*picture).clone();
                        pointer.draw(&mut with, at, &self.view.at(at));
                        self.pointed = Some(Pointed { of: picture.clone(), is, with: Arc::new(with) });
                    }
                    self.pointed.as_ref().map_or_else(|| picture.clone(), |p| p.with.clone())
                }
                None => picture.clone(),
            };
            self.writer.gives(with, self.strip.clone())?;
            // The next one is the same unless something in it goes on.
            self.ready = (!moves && light == 0.0).then_some(picture);
            self.written += 1;
        }
        Ok(())
    }

    /// The picture with all that belongs to it but the pointer.
    fn drawn(&self, at: f64, moves: bool, light: f32) -> RgbImage {
        let view = self.view.at(at);
        let mut out = self.now.near(&view, moves);
        let marks = self.marks.as_ref().filter(|_| !moves).map(|laid| (laid, laid.still(&out)));
        if let Some(lit) = self.lit.as_ref().filter(|_| light > 0.0) {
            lights(&mut out, &on(&lit.at, &view, self.size), light);
        }
        if let Some((laid, still)) = marks {
            laid.plan.paint(&mut out, |n| still[n]);
        }
        out
    }

    /// Nothing is put into a film that shows the time as it was.
    fn puts_in(&self) -> bool {
        self.still.is_some()
    }

    /// Something is about to be done: first the sentence has begun, the
    /// picture is as close as it will be, and what came of the last thing
    /// was seen.
    fn waits(&mut self) -> Result<(), String> {
        self.acted = true;
        let seen = self.came.take().filter(|_| !self.moves()).map_or(0.0, |at| at + SEEN);
        if self.puts_in() {
            self.holds_until(self.acts_from.max(seen))?;
        }
        self.still_for = 0.0;
        self.is_seen();
        Ok(())
    }

    /// Whether the picture goes on changing, whoever does something.
    fn moves(&self) -> bool {
        let long = self.run.last - self.run.since;
        long >= MOVES_FOR && f64::from(self.run.times) >= MOVES * long && self.seen_for - self.run.last < STOOD
    }

    /// What is there now is to be seen for a moment, whatever comes next.
    fn is_seen(&mut self) {
        self.seen_until = self.at() + RESULT;
        self.speaks_until = self.speaks_until.max(self.seen_until);
    }

    fn points(&mut self, x: i32, y: i32, pressed: bool) -> Result<(), String> {
        let to = placed((x as f32, y as f32), self.now.came, self.size);
        let middle = (self.size.0 as f32 / 2.0, self.size.1 as f32 / 2.0);
        let first = self.pointer.is_none();
        let (from, had) = self.pointer.take().map_or((middle, None), |p| (p.at(self.at()), p.ring));
        let far = f64::from((to.0 - from.0).hypot(to.1 - from.1));
        // Pressed all the way: that is something being dragged, and it goes
        // as the hand does.
        let dragged = pressed && far >= 2.0 && !first;
        self.pointer = Some(Pointer { ring: had, ..Pointer::there(from) });
        if dragged {
            self.came = None;
        }
        self.waits()?;
        // That the pointer is over something is no result.
        self.acted = pressed;
        let at = self.at();
        let takes = if dragged || far < 2.0 { 0.0 } else { GOES + GOES_FAR * far / f64::from(self.size.0).hypot(f64::from(self.size.1)) };
        self.pointer = Some(Pointer { from, to, since: at, takes, ring: if pressed { Some((to, at + takes + RING_FOR)) } else { had } });
        if pressed && !shown(&on(&Place::new(to.0, to.1, 1.0, 1.0), &self.view.to, self.size), self.size) && self.outside.last().is_none_or(|last| at - last > 1.0) {
            self.outside.push(at);
        }
        if self.puts_in() {
            let more = if pressed && !dragged { takes + RING_BEFORE } else { takes };
            self.writes((more * f64::from(self.rate)).ceil() as u64)?;
            // Told again at the same place, it is the same action.
            if !dragged && (far >= 2.0 || self.before.is_none()) {
                (self.before, self.lit, self.ready) = (Some((self.now.image.clone(), self.at())), None, None);
            }
        }
        self.is_seen();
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

    fn goes_on(&mut self, passed: f64) -> Result<(), String> {
        self.seen_for += passed;
        self.still_for += passed;
        self.stood += passed;
        // What is heard happens, too.
        if self.hearing.as_ref().is_some_and(|hearing| hearing.sounds(self.until, passed)) {
            self.still_for = 0.0;
        }
        // Somebody speaks: then it is no standstill.
        if self.still.is_some_and(|most| self.still_for > most) && self.at() >= self.speaks_until {
            self.left_out += passed;
            self.rests = true;
            return Ok(());
        }
        let (at, rested) = (self.at() + self.credit, std::mem::take(&mut self.rests));
        if let Some((hearing, from)) = self.hearing.as_mut().zip(self.until.checked_sub(Duration::from_secs_f64(passed))) {
            hearing.goes_on(at, from, passed, rested);
        }
        self.credit += passed;
        let whole = (self.credit * f64::from(self.rate)) as u64;
        self.credit -= whole as f64 / f64::from(self.rate);
        self.writes(whole)
    }

    fn shows(&mut self, image: RgbImage) {
        self.pictures += 1;
        let new = Now::of(image, self.size);
        // Shown whole, it stays whole when it has another size.
        if new.came != self.now.came && self.view.to == rest(&lies(self.now.came, self.size), self.size) {
            self.view = Close::rests(new.came, self.size);
            self.ready = None;
        }
        if new.image != self.now.image {
            self.ready = None;
        }
        self.now = new;
        if changed(&self.mark, &self.now.image) {
            let at = self.at();
            let before = std::mem::replace(&mut self.mark, self.now.image.clone());
            if std::mem::take(&mut self.stood) >= STOOD {
                self.new_since = Some((before, at));
            }
            self.still_for = 0.0;
            if self.seen_for - self.run.last >= STOOD {
                self.run = Run { since: self.seen_for, ..Run::default() };
            }
            (self.run.last, self.run.times) = (self.seen_for, self.run.times + 1);
            if self.acted {
                self.came = Some(at);
            }
            if let (Some(most), Some((before, _))) = (self.still, self.new_since.as_ref().filter(|(_, since)| at - since <= COMES)) {
                let much = to_read(before, &self.mark);
                if much > 0.0 {
                    self.speaks_until = self.speaks_until.max(at + most + READS * much);
                }
            }
        }
        let at = self.at();
        match (&self.before, &self.pointer) {
            // What comes of it may come in parts, letter by letter.
            (Some((before, since)), Some(pointer)) if at - since < RESULT => {
                if let Some(place) = came_of(before, &self.now.image, pointer.to) {
                    // Something else than until now: it has its own time.
                    let since = self.lit.as_ref().filter(|lit| shares(&lit.at, &place)).map_or(at, |lit| lit.since);
                    self.lit = Some(Lit { at: place, since });
                    self.ready = None;
                }
            }
            _ => self.before = None,
        }
    }

    fn unseen(&mut self, passed: f64, why: &str) {
        self.rests = false;
        let at = self.at();
        match self.unseen.last_mut() {
            Some(last) if last.why == why && last.at == at => last.seconds += passed,
            _ => self.unseen.push(Unseen { at, seconds: passed, why: why.to_string() }),
        }
    }

    /// A place as it was said, in points of the film.
    fn put(&self, at: &Place, seen: Option<(u32, u32)>, came: (u32, u32)) -> Place {
        let (w, h) = seen.unwrap_or(self.size);
        let came = if seen.is_some() { came } else { self.size };
        let (kx, ky) = (came.0 as f32 / w.max(1) as f32, came.1 as f32 / h.max(1) as f32);
        let one = |x: f32, y: f32| placed((x * kx, y * ky), came, self.size);
        let (from, to) = (one(at.x, at.y), one(at.x + at.w, at.y + at.h));
        Place::new(from.0, from.1, to.0 - from.0, to.1 - from.1)
    }

    /// How all that is asked for is shown in what is there then, or why it
    /// cannot be. Nothing has begun yet.
    fn fits(&self, step: &Step, now: &Now) -> Result<Shows, String> {
        let whole = lies(now.came, self.size);
        let rest = rest(&whole, self.size);
        if step.close.is_none() && step.marks.is_empty() {
            return Ok(Shows { view: rest, lies: whole, marks: None });
        }
        let one = step.one.as_ref().map_or(whole, |one| self.put(one, step.seen, now.came));
        if let Some((w, h)) = step.seen {
            let (is, was) = (now.came.0 as f32 / now.came.1.max(1) as f32, w as f32 / h.max(1) as f32);
            if (is / was - 1.0).abs() > 0.03 {
                return Err(format!("The picture the places are from ({w}x{h}) shows another part, or it has another shape now ({}x{}): look at the whole of what is filmed once more, and say them from that.", now.came.0, now.came.1));
            }
        }
        let ink = Ink::of(&now.image);
        let marks: Vec<Mark> = step.marks.iter().map(|m| Mark { at: self.put(&m.at, step.seen, now.came), ..m.clone() }).collect();
        let close = step.close.as_ref().map(|at| self.put(at, step.seen, now.came));
        if let Some(at) = close.iter().chain(marks.iter().map(|m| &m.at)).find(|at| !shown(at, self.size)) {
            return Err(format!("[{:.0},{:.0},{:.0},{:.0}] is not in the picture ({}x{}).", at.x, at.y, at.w, at.h, self.size.0, self.size.1));
        }
        let views = close.map_or(vec![rest], |at| {
            let at = if step.snug { ink.snug(&at) } else { at };
            views(&ink.name_of(&at).map_or(at, |name| at.and(&name)), &one, rest, self.size)
        });
        if marks.is_empty() {
            return Ok(Shows { view: views[0], lies: if views[0] == rest { whole } else { one }, marks: None });
        }
        // As close as it can be with room for what is written.
        let mut best: Option<(Place, Plan)> = None;
        for view in views {
            let there: Vec<Mark> = marks.iter().filter(|m| m.at.within(&view).w > 0.0 && m.at.within(&view).h > 0.0).cloned().collect();
            let times = self.size.0 as f32 / view.w;
            let plan = Plan::new(&now.image, &ink, &view, &there, (times * 0.85).clamp(1.0, 2.0)).map_err(|why| format!("{why}."))?;
            let clear = plan.clear;
            if clear || best.as_ref().is_none_or(|(_, last)| plan.cost < last.cost) {
                best = Some((view, plan));
            }
            if clear {
                break;
            }
        }
        let Some((view, plan)) = best else { return Err("The marks have no place in the picture.".into()) };
        let bare = now.near(&view, false);
        Ok(Shows { view, lies: if view == rest { whole } else { one }, marks: Some(Laid::new(plan, bare)) })
    }

    fn chapter(&mut self, step: Step, shows: Shows, now: Option<Now>) -> Result<Begun, String> {
        self.holds_until(self.speaks_until)?;
        let at = self.at();
        // What is said right after the beginning is for the beginning.
        let begins = if self.chapters.is_empty() && at < 1.0 { 0.0 } else { at };
        // One that nothing was shown in is no chapter.
        if self.chapters.last().is_some_and(|last| last.at == begins) {
            self.chapters.pop();
        }
        let title = step.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut uncaptioned = None;
        if let Some(under) = &mut self.strip {
            let (w, h) = under.dimensions();
            *under = Arc::new(strip(&title, w, h).or_else(|why| {
                uncaptioned = Some(why);
                strip("", w, h)
            })?);
        }
        self.chapters.push(Chapter { at: begins, title });
        self.speaks_until = at + step.least.max(0.0);
        self.acts_from = at;
        if let Some((rate, samples)) = step.sound.as_ref().filter(|(rate, samples)| *rate > 0 && !samples.is_empty()) {
            let samples = to_rate(samples, *rate);
            let long = samples.len() as f64 / f64::from(SOUND);
            self.acts_from = at + long.min(LEADS);
            self.speaks_until = self.speaks_until.max(at + long + BREATH);
            self.spoken.push(((at * f64::from(SOUND)).round() as u64, samples));
        }
        let times = self.goes_to(shows, now);
        Ok(Begun { at: begins, times, uncaptioned })
    }

    /// The same chapter goes on with another look, or with something else.
    fn turns(&mut self, shows: Shows, now: Option<Now>) -> Result<Begun, String> {
        if self.puts_in() {
            self.holds_until(self.seen_until)?;
        }
        let at = self.at();
        let times = self.goes_to(shows, now);
        if self.puts_in() {
            self.is_seen();
        }
        Ok(Begun { at, times, uncaptioned: None })
    }

    /// Shows it so from here on; gives how many times as large. Something else
    /// is there at once, and whole first, so that one sees what it is.
    fn goes_to(&mut self, shows: Shows, now: Option<Now>) -> f32 {
        let (at, to) = (self.at(), shows.view);
        let (mut from, mut lay, new) = (self.view.at(at), self.view.lies(at), now.is_some());
        if let Some(now) = now {
            lay = lies(now.came, self.size);
            from = rest(&lay, self.size);
            self.pictures += 1;
            self.mark = now.image.clone();
            self.now = now;
            // They belong to what was there before.
            (self.pointer, self.before, self.lit) = (None, None, None);
        }
        // The first picture of a film is close already.
        let goes = from != to && at > 0.0;
        self.view = Close { from, to, lies: (lay, shows.lies), size: self.size, since: at, until: if goes { at + CLOSER } else { at } };
        self.marks = shows.marks;
        if goes || self.marks.is_some() {
            self.acts_from = self.acts_from.max(self.view.until + if self.marks.is_some() { READS_MARKS } else { LOOKS });
            self.speaks_until = self.speaks_until.max(self.acts_from);
        }
        (self.still_for, self.ready) = (0.0, None);
        if new && self.puts_in() {
            self.is_seen();
        }
        self.size.0 as f32 / to.w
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
        line_of(&self.writer.line.0).waiting.clear();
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
        let spoken: Vec<(f64, f64)> = self.spoken.iter().map(|(from, samples)| (*from as f64, samples.len() as f64)).map(|(from, long)| (from / f64::from(SOUND), (from + long) / f64::from(SOUND))).collect();
        let played = part(&self.path, "played.wav");
        let sound = self.hearing.take().map(|mut hearing| hearing.writes(&played, seconds, &spoken).unwrap_or_else(|e| Sound { seconds: 0.0, why: Some(format!("it could not be kept: {e}")) }));
        let heard = sound.as_ref().filter(|sound| sound.seconds > 0.0).map(|_| played.as_path());
        if let Err(why) = put_together(&self.path, seconds, &self.chapters, &self.spoken, heard) {
            let _ = std::fs::remove_file(&played);
            return Err(self.broke(why));
        }
        for kind in ["mkv", "wav", "txt", "played.wav"] {
            let _ = std::fs::remove_file(part(&self.path, kind));
        }
        Ok(Done {
            pace: if self.seen_for > 0.0 { self.pictures as f64 / self.seen_for } else { 0.0 },
            size: self.whole(), path: self.path, seconds, chapters: self.chapters, left_out: self.left_out, held: self.held, unseen: self.unseen, outside: self.outside, over, in_browsers: self.how != Encoder::Plain, sound,
        })
    }
}

/// One sheet of a finished film: how it begins, and each chapter as it
/// begins and where it has gone on for a while. Whoever made it has not seen
/// it yet.
pub fn sheet(done: &Done) -> Result<Vec<u8>, String> {
    let frames = moments(done).into_iter().filter_map(|at| {
        let out = ffmpeg().args(["-hide_banner", "-v", "error", "-ss", &format!("{at:.3}"), "-i"]).arg(&done.path)
            .args(["-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "pipe:1"]).stdin(Stdio::null()).output().ok()?;
        Some((at, image::load_from_memory(&out.stdout).ok()?.to_rgb8()))
    }).collect();
    crate::film(frames)
}

/// The moments on it, at most twelve.
fn moments(done: &Done) -> Vec<f64> {
    const MOST: usize = 12;
    let last = (done.seconds - 0.3).max(0.0);
    let mut starts: Vec<f64> = done.chapters.iter().map(|c| c.at).collect();
    if starts.len() < 2 {
        starts = (0..6).map(|n| done.seconds * f64::from(n) / 6.0).collect();
    }
    let ends = starts.iter().skip(1).copied().chain([done.seconds]);
    let mut all: Vec<f64> = std::iter::once(0.2).chain(starts.iter().zip(ends).flat_map(|(from, to)| [from + 0.6, from + (to - from) * 0.75])).map(|at| at.min(last)).collect();
    all.sort_by(f64::total_cmp);
    all.dedup_by(|b, a| *b - *a < 0.4);
    let n = all.len();
    if n <= MOST { all } else { (0..MOST).map(|k| all[k * (n - 1) / (MOST - 1)]).collect() }
}

fn rate((w, h): (u32, u32)) -> u32 {
    let points = (u64::from(w) * u64::from(h)).max(1);
    ((u64::from(RATE) * POINTS / points) as u32).clamp(RATE_LEAST, RATE)
}

/// A file beside the film that is there while it is made.
fn part(path: &Path, kind: &str) -> PathBuf {
    path.with_extension(format!("part.{kind}"))
}

/// What is there now.
struct Now {
    /// In the shape of the film.
    image: RgbImage,
    /// As it came, where the film is too small for it: shown close it has all
    /// its points.
    full: Option<RgbImage>,
    /// The size it came in.
    came: (u32, u32),
}

impl Now {
    fn of(image: RgbImage, size: (u32, u32)) -> Now {
        let came = image.dimensions();
        let small = shaped(&image, size);
        Now { image: small, full: (came.0 > size.0 + 1 || came.1 > size.1 + 1).then_some(image), came }
    }

    /// The part `view` of the film as large as the film is.
    fn near(&self, view: &Place, moves: bool) -> RgbImage {
        let size = self.image.dimensions();
        match &self.full {
            _ if *view == all(size) => self.image.clone(),
            Some(full) if !moves => sharp(full, view, size),
            _ => larger(&self.image, view),
        }
    }
}

/// The same as [`larger`] gives of the film's picture, from the one it was
/// made of.
fn sharp(full: &RgbImage, view: &Place, size: (u32, u32)) -> RgbImage {
    let came = full.dimensions();
    // Where all of it would be, and what of that is in the picture.
    let whole = on(&lies(came, size), view, size);
    let seen = whole.within(&all(size));
    let mut out = RgbImage::from_pixel(size.0, size.1, EDGE);
    let (w, h) = (seen.w.round() as u32, seen.h.round() as u32);
    if w == 0 || h == 0 {
        return out;
    }
    let (kx, ky) = (came.0 as f32 / whole.w, came.1 as f32 / whole.h);
    let end = |v: f32, most: u32| (v.round().max(0.0) as u32).min(most);
    let (x, y) = (end((seen.x - whole.x) * kx, came.0 - 1), end((seen.y - whole.y) * ky, came.1 - 1));
    let part = imageops::crop_imm(full, x, y, end(seen.w * kx, came.0 - x).max(1), end(seen.h * ky, came.1 - y).max(1)).to_image();
    imageops::replace(&mut out, &imageops::resize(&part, w, h, imageops::FilterType::CatmullRom), seen.x.round() as i64, seen.y.round() as i64);
    out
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

/// Where a place of a picture of this size is in the film: as [`shaped`] puts it.
fn placed((x, y): (f32, f32), came: (u32, u32), (w, h): (u32, u32)) -> (f32, f32) {
    let (sw, sh) = if came.0 > w + 1 || came.1 > h + 1 { crate::source::fit(came.0, came.1, w, h) } else { came };
    let one = |v: f32, from: u32, to: u32, all: u32| v * to as f32 / from.max(1) as f32 + (all.saturating_sub(to) / 2) as f32;
    (one(x, came.0, sw, w), one(y, came.1, sh, h))
}

/// Where a whole picture of this size is in the film. Around it is the ground.
fn lies(came: (u32, u32), size: (u32, u32)) -> Place {
    let (from, to) = (placed((0.0, 0.0), came, size), placed((came.0 as f32, came.1 as f32), came, size));
    Place::new(from.0, from.1, to.0 - from.0, to.1 - from.1)
}

/// `view` moved so that it shows no ground beside what lies there while that
/// fills it, and as much on both sides where it does not: each direction for
/// itself.
fn held(view: &Place, lies: &Place, size: (u32, u32)) -> Place {
    let one = |at: f32, long: f32, from: f32, is: f32, most: u32| {
        let at = if is >= long { at.min(from + is - long).max(from) } else { from + (is - long) / 2.0 };
        at.min(most as f32 - long).max(0.0)
    };
    Place::new(one(view.x, view.w, lies.x, lies.w, size.0), one(view.y, view.h, lies.y, lies.h, size.1), view.w, view.h)
}

/// What is shown of the film where nothing is shown close: all that lies there,
/// as large as it is still sharp.
fn rest(lies: &Place, size: (u32, u32)) -> Place {
    let whole = all(size);
    let part = (lies.w / whole.w).max(lies.h / whole.h).max(1.0 / LARGER);
    if part > AS_IT_IS {
        return whole;
    }
    let view = held(&Place::new(0.0, 0.0, (whole.w * part).ceil(), (whole.h * part).ceil()), lies, size);
    Place::new(view.x.round(), view.y.round(), view.w, view.h)
}

fn all((w, h): (u32, u32)) -> Place {
    Place::new(0.0, 0.0, w as f32, h as f32)
}

fn shown(at: &Place, size: (u32, u32)) -> bool {
    let part = at.within(&all(size));
    part.w > 0.0 && part.h > 0.0
}

/// The parts of the picture that show this place close, in the shape of the
/// film: the closest first, with the place in the middle, then with more room
/// on one side of it, then less close. None goes beyond what it is in, which
/// lies at `lies`. `rest`: how it is shown where nothing is close.
fn views(at: &Place, lies: &Place, rest: Place, size: (u32, u32)) -> Vec<Place> {
    let whole = all(size);
    let at = at.within(&whole);
    let least = (at.w / whole.w * 1.15).max(at.h / whole.h * 1.15).max(1.0 / CLOSEST).max(ACROSS / whole.w).min(1.0);
    let mut out: Vec<Place> = Vec::new();
    for less in [1.0, 1.12, 1.25, 1.4, 1.6, 1.8] {
        let part = (least * less).min(1.0);
        let (w, h, (x, y)) = ((whole.w * part).round(), (whole.h * part).round(), at.middle());
        let (x, y) = (x - w / 2.0, y - h / 2.0);
        // A little stays around it on the narrow side, too.
        let (mx, my) = (((w - at.w) / 2.0).min(w * 0.04), ((h - at.h) / 2.0).min(h * 0.04));
        for (x, y) in [(x, y), (at.x - mx, y), (at.x + at.w + mx - w, y), (x, at.y - my), (x, at.y + at.h + my - h)] {
            let view = held(&Place::new(x, y, w, h), lies, size);
            if !out.contains(&view) && rest.w >= view.w * CLOSE {
                out.push(view);
            }
        }
    }
    out.push(rest);
    out
}

/// How a chapter is shown.
struct Shows {
    view: Place,
    /// Where that is which is shown.
    lies: Place,
    marks: Option<Laid>,
}

/// The marks of a chapter where they lie.
struct Laid {
    plan: Plan,
    /// What was there when they were put there.
    bare: RgbImage,
    /// The points each one is drawn on.
    over: Vec<Vec<u32>>,
}

impl Laid {
    fn new(plan: Plan, bare: RgbImage) -> Laid {
        let over = plan.over(&bare);
        Laid { plan, bare, over }
    }

    /// Which of them are still to be seen: one that lies over something new
    /// would hide it.
    fn still(&self, now: &RgbImage) -> Vec<bool> {
        let (bare, now) = (self.bare.as_raw(), now.as_raw());
        self.over.iter().map(|over| {
            let new = over.iter().filter(|at| {
                let at = **at as usize * 3;
                other(&bare[at..at + 3], &now[at..at + 3])
            }).count();
            // A caret that blinks is nothing new.
            new <= (over.len() / 100).max(40)
        }).collect()
    }
}

/// Where a place of the picture is while only `view` of it is shown.
fn on(at: &Place, view: &Place, (w, h): (u32, u32)) -> Place {
    let (kx, ky) = (w as f32 / view.w, h as f32 / view.h);
    Place::new((at.x - view.x) * kx, (at.y - view.y) * ky, at.w * kx, at.h * ky)
}

/// Slow at both ends.
fn eased(part: f64) -> f32 {
    let t = part.clamp(0.0, 1.0) as f32;
    t * t * (3.0 - 2.0 * t)
}

/// The part of the picture that is shown, and the way there.
struct Close {
    from: Place,
    to: Place,
    /// Where that is which is shown, before and after.
    lies: (Place, Place),
    /// The whole film.
    size: (u32, u32),
    since: f64,
    until: f64,
}

impl Close {
    /// All of a picture of this size.
    fn rests(came: (u32, u32), size: (u32, u32)) -> Close {
        let lies = lies(came, size);
        let view = rest(&lies, size);
        Close { from: view, to: view, lies: (lies, lies), size, since: 0.0, until: 0.0 }
    }

    fn at(&self, at: f64) -> Place {
        if at >= self.until {
            return self.to;
        }
        held(&self.between(&self.from, &self.to, at), &self.lies(at), self.size)
    }

    fn lies(&self, at: f64) -> Place {
        if at >= self.until { self.lies.1 } else { self.between(&self.lies.0, &self.lies.1, at) }
    }

    fn between(&self, a: &Place, b: &Place, at: f64) -> Place {
        let t = eased((at - self.since) / (self.until - self.since));
        let one = |a: f32, b: f32| a + (b - a) * t;
        Place::new(one(a.x, b.x), one(a.y, b.y), one(a.w, b.w), one(a.h, b.h))
    }
}

/// `view` as large as the picture is: sharp, and without a tremble on the way
/// there, for parts of a point count. What lies beyond the view does not shine
/// in at its edge.
fn larger(image: &RgbImage, view: &Place) -> RgbImage {
    /// Shares of four points beside each other, which are this together.
    const ONE: f32 = 4096.0;
    let (w, h) = image.dimensions();
    let ways = |from: f32, long: f32, count: u32| -> Vec<([usize; 4], [i32; 4])> {
        let last = ((from + long).round() as i64 - 1).clamp(0, i64::from(count) - 1);
        let first = (from.round() as i64).clamp(0, last);
        (0..count).map(|n| {
            let at = from + (n as f32 + 0.5) * long / count as f32 - 0.5;
            let (low, t) = (at.floor() as i64, at - at.floor());
            let (t2, t3) = (t * t, t * t * t);
            let mut shares = [(2.0 * t2 - t3 - t) / 2.0, (3.0 * t3 - 5.0 * t2 + 2.0) / 2.0, (4.0 * t2 - 3.0 * t3 + t) / 2.0, (t3 - t2) / 2.0].map(|s| (s * ONE).round() as i32);
            shares[1] += ONE as i32 - shares.iter().sum::<i32>();
            (std::array::from_fn(|i| (low + i as i64 - 1).clamp(first, last) as usize), shares)
        }).collect()
    };
    let (columns, lines) = (ways(view.x, view.w, w), ways(view.y, view.h, h));
    let (Some(top), Some(bottom)) = (lines.first().map(|l| l.0[0]), lines.last().map(|l| l.0[3])) else { return image.clone() };
    let (raw, wide) = (image.as_raw(), w as usize * 3);
    // Across first, for the lines that are in it; 64ths of a value.
    let across: Vec<Vec<i16>> = meccha_pixels::at_once(bottom + 1 - top, |y| {
        let line = &raw[(top + y) * wide..][..wide];
        columns.iter().flat_map(|(at, shares)| (0..3).map(move |c| ((0..4).map(|i| i32::from(line[at[i] * 3 + c]) * shares[i]).sum::<i32>() >> 6) as i16)).collect()
    });
    let out = meccha_pixels::at_once(h as usize, |y| {
        let (at, shares) = &lines[y];
        let [a, b, c, d] = at.map(|n| &across[n - top][..wide]);
        (0..wide).map(|i| ((i32::from(a[i]) * shares[0] + i32::from(b[i]) * shares[1] + i32::from(c[i]) * shares[2] + i32::from(d[i]) * shares[3] + (1 << 17)) >> 18).clamp(0, 255) as u8).collect::<Vec<u8>>()
    }).concat();
    RgbImage::from_raw(w, h, out).unwrap_or_else(|| image.clone())
}

/// What an action changed, and since when it is seen.
struct Lit {
    at: Place,
    since: f64,
}

impl Lit {
    fn strength(&self, at: f64) -> f32 {
        if at < self.since + LIT { 0.5 * (1.0 - ((at - self.since) / LIT) as f32) } else { 0.0 }
    }
}

/// Lays a light over a place that lets everything through.
fn lights(image: &mut RgbImage, at: &Place, share: f32) {
    let at = at.within(&all(image.dimensions()));
    for y in at.y as u32..((at.y + at.h).ceil() as u32).min(image.height()) {
        for x in at.x as u32..((at.x + at.w).ceil() as u32).min(image.width()) {
            for (is, light) in image.get_pixel_mut(x, y).0.iter_mut().zip([255.0, 214.0, 60.0]) {
                *is = (f32::from(*is) * (1.0 - share) + light * share) as u8;
            }
        }
    }
}

/// Whether a point is plainly another one.
fn other(a: &[u8], b: &[u8]) -> bool {
    a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 24)
}

fn shares(a: &Place, b: &Place) -> bool {
    let both = a.within(b);
    both.w > 0.0 && both.h > 0.0
}

/// Something that is another in one picture than in the one before.
#[derive(Debug, PartialEq)]
struct Part {
    at: Place,
    /// Only a line around something: it is chosen now, or no longer.
    frame: bool,
}

/// All that is another between two pictures, each thing by itself: what is
/// close together is one. A caret alone is nothing.
fn parts(before: &RgbImage, now: &RgbImage) -> Vec<Part> {
    /// Points along a side of the squares that are looked at.
    const SIDE: usize = 8;
    let (w, h) = (now.width() as usize, now.height() as usize);
    let (across, down) = (w.div_ceil(SIDE), h.div_ceil(SIDE));
    // In each square: left, top, right, bottom of what is another.
    let mut squares: Vec<Option<[usize; 4]>> = vec![None; across * down];
    for (y, (a, b)) in before.as_raw().chunks_exact(w * 3).zip(now.as_raw().chunks_exact(w * 3)).enumerate().filter(|(_, (a, b))| a != b) {
        for (x, _) in a.chunks_exact(3).zip(b.chunks_exact(3)).enumerate().filter(|(_, (a, b))| other(a, b)) {
            let is = squares[y / SIDE * across + x / SIDE].get_or_insert([x, y, x + 1, y + 1]);
            *is = [is[0].min(x), is[1].min(y), is[2].max(x + 1), is[3].max(y + 1)];
        }
    }
    let caret = (h / 250).max(3);
    let mut out = Vec::new();
    for first in 0..squares.len() {
        let Some(mut all) = squares[first].take() else { continue };
        let (mut next, mut had) = (vec![first], vec![all]);
        while let Some(at) = next.pop() {
            let (x, y) = (at % across, at / across);
            for y in y.saturating_sub(1)..(y + 2).min(down) {
                // Between words is more room than between lines.
                for x in x.saturating_sub(2)..(x + 3).min(across) {
                    if let Some(one) = squares[y * across + x].take() {
                        all = [all[0].min(one[0]), all[1].min(one[1]), all[2].max(one[2]), all[3].max(one[3])];
                        next.push(y * across + x);
                        had.push(one);
                    }
                }
            }
        }
        let (wide, high) = (all[2] - all[0], all[3] - all[1]);
        if wide <= caret && high > 2 * wide {
            continue;
        }
        let edge = (high / 5).max(4);
        let inside = |[left, top, right, bottom]: &[usize; 4]| *left < all[2].saturating_sub(edge) && *right > all[0] + edge && *top < all[3].saturating_sub(edge) && *bottom > all[1] + edge;
        let frame = high > 2 * edge && wide > 2 * edge && !had.iter().any(inside);
        out.push(Part { at: Place::new(all[0] as f32, all[1] as f32, wide as f32, high as f32), frame });
    }
    out
}

/// What came of an action at this place: of all that is another now the one
/// nearest to it, first of all in the same line. Of a whole new page there is
/// nothing to point out.
fn came_of(before: &RgbImage, now: &RgbImage, (x, y): (f32, f32)) -> Option<Place> {
    const PAGE: usize = 12;
    let all = parts(before, now);
    let area: f32 = all.iter().filter(|p| !p.frame).map(|p| p.at.w * p.at.h).sum();
    if all.len() > PAGE || area > now.width() as f32 * now.height() as f32 / 6.0 {
        return None;
    }
    let far = |p: &&Part| {
        let (dx, dy) = ((p.at.x - x).max(x - p.at.x - p.at.w).max(0.0), (p.at.y - y).max(y - p.at.y - p.at.h).max(0.0));
        (dx / 4.0).hypot(dy)
    };
    let nearest = |frames: bool| all.iter().filter(|p| p.frame == frames).min_by(|a, b| far(a).total_cmp(&far(b)));
    nearest(false).or_else(|| nearest(true)).map(|p| p.at.grown(3.0))
}

struct Pointer {
    from: (f32, f32),
    to: (f32, f32),
    since: f64,
    takes: f64,
    /// Where it pressed, and until when that is shown.
    ring: Option<((f32, f32), f64)>,
}

impl Pointer {
    /// The arrow, its tip at 0, 0, in twentieths of its height.
    const SHAPE: [(f64, f64); 7] = [(0.0, 0.0), (0.0, 16.5), (3.8, 12.9), (6.4, 19.0), (9.2, 17.8), (6.6, 11.9), (11.7, 11.7)];

    fn there(at: (f32, f32)) -> Pointer {
        Pointer { from: at, to: at, since: 0.0, takes: 0.0, ring: None }
    }

    fn is(&self, at: f64) -> Points {
        (self.at(at), self.ring.filter(|(_, until)| at < *until).map(|(place, _)| place))
    }

    fn at(&self, at: f64) -> (f32, f32) {
        let t = if self.takes > 0.0 { eased((at - self.since) / self.takes) } else { 1.0 };
        (self.from.0 + (self.to.0 - self.from.0) * t, self.from.1 + (self.to.1 - self.from.1) * t)
    }

    /// As large as ever, also where the picture is shown close.
    fn draw(&self, image: &mut RgbImage, at: f64, view: &Place) {
        let scale = (f64::from(image.height()) / 36.0).max(18.0) / 20.0;
        let size = image.dimensions();
        let place = |(x, y): (f32, f32)| {
            let at = on(&Place::new(x, y, 0.0, 0.0), view, size);
            (at.x.round() as i32, at.y.round() as i32)
        };
        if let Some((x, y)) = self.ring.filter(|(_, until)| at < *until).map(|(at, _)| place(at)) {
            let (outer, inner) = (13.0 * scale, 10.0 * scale);
            paint(image, x, y, outer.ceil() as i32, |dx, dy| {
                let away = dx.hypot(dy);
                (inner..outer).contains(&away).then_some(Rgb([235, 90, 30]))
            });
        }
        let (x, y) = place(self.at(at));
        paint(image, x, y, (21.0 * scale).ceil() as i32, |dx, dy| {
            let (px, py) = (dx / scale, dy / scale);
            let (mut inside, mut near) = (false, f64::MAX);
            for (n, a) in Pointer::SHAPE.iter().enumerate() {
                let b = Pointer::SHAPE[(n + 1) % Pointer::SHAPE.len()];
                if (a.1 > py) != (b.1 > py) && px < (b.0 - a.0) * (py - a.1) / (b.1 - a.1) + a.0 {
                    inside = !inside;
                }
                let (vx, vy) = (b.0 - a.0, b.1 - a.1);
                let along = (((px - a.0) * vx + (py - a.1) * vy) / (vx * vx + vy * vy)).clamp(0.0, 1.0);
                near = near.min((px - a.0 - along * vx).hypot(py - a.1 - along * vy));
            }
            // White on dark and dark on white: seen on every page.
            if near < 1.1 { Some(Rgb([20, 20, 20])) } else { inside.then_some(Rgb([255, 255, 255])) }
        });
    }
}

/// Colors the points around a place that `color` has one for.
fn paint(image: &mut RgbImage, x: i32, y: i32, reach: i32, color: impl Fn(f64, f64) -> Option<Rgb<u8>>) {
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let (Ok(px), Ok(py)) = (u32::try_from(x + dx), u32::try_from(y + dy)) else { continue };
            if px < image.width() && py < image.height() {
                if let Some(color) = color(f64::from(dx), f64::from(dy)) {
                    image.put_pixel(px, py, color);
                }
            }
        }
    }
}

/// How much there is to read in what is new, from nothing to a page full of
/// it. An area of one color is no more to read than it was.
fn to_read(before: &RgbImage, now: &RgbImage) -> f64 {
    /// So many fields lie beside each other, and this share of them filled
    /// is a full page: lines have gaps and pages have margins.
    const ACROSS: usize = 48;
    const FULL: f64 = 0.2;
    if before.dimensions() != now.dimensions() {
        return 1.0;
    }
    let width = now.width() as usize;
    let side = (width / ACROSS).max(8);
    let (across, down) = (width.div_ceil(side), (now.height() as usize).div_ceil(side));
    let (mut new, mut edges) = (vec![0usize; across * down], vec![0usize; across * down]);
    let far = |a: &[u8], b: &[u8], most: u8| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > most);
    for (y, (was, is)) in before.as_raw().chunks_exact(width * 3).zip(now.as_raw().chunks_exact(width * 3)).enumerate().step_by(2) {
        for (x, (a, b)) in was.chunks_exact(3).zip(is.chunks_exact(3)).enumerate() {
            let field = y / side * across + x / side;
            new[field] += usize::from(far(a, b, 8));
            edges[field] += usize::from(x > 0 && far(&is[x * 3 - 3..x * 3], b, 60));
        }
    }
    // Every second line was looked at.
    let enough = side * side / 2 / 25;
    let filled = new.iter().zip(&edges).filter(|(new, edges)| **new > enough && **edges > enough).count();
    (filled as f64 / (across * down) as f64 / FULL).min(1.0)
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
            Encoder::X264 => &["-preset", "veryfast", "-crf", "18", "-tune", "zerolatency"],
            Encoder::Plain => &["-q:v", "3"],
            _ => &["-b:v", "8M"],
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

/// A picture on its way into the film, and how many times it is shown.
struct Shown {
    picture: Arc<RgbImage>,
    strip: Option<Arc<RgbImage>>,
    times: u64,
}

impl Shown {
    fn bytes(&self) -> usize {
        self.picture.as_raw().len()
    }
}

#[derive(Default)]
struct Line {
    waiting: VecDeque<Shown>,
    bytes: usize,
    ended: bool,
    broke: Option<String>,
}

/// Writes on a thread of its own. Ten seconds of a still take seconds to
/// write, and whoever waited for that would not see what happens meanwhile.
struct Pen {
    line: Arc<(Mutex<Line>, Condvar)>,
    thread: Option<JoinHandle<Result<(), String>>>,
}

fn line_of(line: &Mutex<Line>) -> MutexGuard<'_, Line> {
    line.lock().unwrap_or_else(|p| p.into_inner())
}

impl Pen {
    fn begins(mut writer: Writer) -> Result<Pen, String> {
        let line = Arc::<(Mutex<Line>, Condvar)>::default();
        let its = line.clone();
        let writes = move || loop {
            let next = {
                let mut line = line_of(&its.0);
                loop {
                    match line.waiting.pop_front() {
                        Some(next) => break next,
                        None if line.ended => return writer.end(),
                        None => line = its.1.wait(line).unwrap_or_else(|p| p.into_inner()),
                    }
                }
            };
            let wrote = (0..next.times).try_for_each(|_| {
                writer.write(next.picture.as_raw())?;
                next.strip.as_ref().map_or(Ok(()), |strip| writer.write(strip.as_raw()))
            });
            let mut line = line_of(&its.0);
            line.bytes -= next.bytes();
            if let Err(why) = &wrote {
                line.broke = Some(why.clone());
                line.waiting.clear();
            }
            drop(line);
            its.1.notify_all();
            wrote?;
        };
        let thread = std::thread::Builder::new().name("record-writes".into()).spawn(writes).map_err(|e| format!("The film cannot be written: {e}."))?;
        Ok(Pen { line, thread: Some(thread) })
    }

    /// The next picture. It waits only where too many do already.
    fn gives(&mut self, picture: Arc<RgbImage>, strip: Option<Arc<RgbImage>>) -> Result<(), String> {
        let next = Shown { picture, strip, times: 1 };
        let mut line = line_of(&self.line.0);
        loop {
            if let Some(why) = &line.broke {
                return Err(why.clone());
            }
            let same = |last: &&mut Shown| Arc::ptr_eq(&last.picture, &next.picture) && match (&last.strip, &next.strip) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (a, b) => a.is_none() && b.is_none(),
            };
            if let Some(last) = line.waiting.back_mut().filter(same) {
                last.times += 1;
                return Ok(());
            }
            if line.bytes == 0 || line.bytes + next.bytes() <= AHEAD {
                break;
            }
            line = self.line.1.wait(line).unwrap_or_else(|p| p.into_inner());
        }
        line.bytes += next.bytes();
        line.waiting.push_back(next);
        drop(line);
        self.line.1.notify_all();
        Ok(())
    }

    /// No picture comes any more; waits until all are written.
    fn end(&mut self) -> Result<(), String> {
        line_of(&self.line.0).ended = true;
        self.line.1.notify_all();
        self.thread.take().map_or(Ok(()), |thread| thread.join().unwrap_or_else(|_| Err("The film could not be written.".into())))
    }
}

impl Drop for Pen {
    fn drop(&mut self) {
        let _ = self.end();
    }
}

/// The pictures with the sentences and the chapters, as one file. `heard`:
/// what the computer played, as long as the film.
fn put_together(path: &Path, seconds: f64, chapters: &[Chapter], spoken: &[(u64, Vec<i16>)], heard: Option<&Path>) -> Result<(), String> {
    let file = |kind: &str| part(path, kind);
    let failed = |e: std::io::Error| format!("The film could not be put together: {e}.");
    let mut command = ffmpeg();
    command.args(["-hide_banner", "-v", "error", "-y", "-i"]).arg(file("mkv"));
    let mut maps = vec!["-map".to_string(), "0:v".into()];
    let mut inputs = 1;
    if !spoken.is_empty() {
        write_sound(&file("wav"), (seconds * f64::from(SOUND)).round() as u64, spoken).map_err(failed)?;
        command.arg("-i").arg(file("wav"));
        inputs += 1;
    }
    if let Some(heard) = heard {
        command.arg("-i").arg(heard);
        inputs += 1;
    }
    match (spoken.is_empty(), heard.is_some()) {
        (true, false) => {}
        // Each as loud as it is: mixing them elsewhere would halve both.
        (false, true) => maps.extend(["-filter_complex".into(), format!("[1:a]aresample={HEARD},pan=stereo|c0=c0|c1=c0[says];[says][2:a]amerge=inputs=2,pan=stereo|c0=c0+c2|c1=c1+c3[all]"), "-map".into(), "[all]".into()]),
        _ => maps.extend(["-map".into(), "1:a".into()]),
    }
    if !chapters.is_empty() {
        std::fs::write(file("txt"), contents(chapters, seconds)).map_err(failed)?;
        command.args(["-f", "ffmetadata", "-i"]).arg(file("txt"));
        maps.extend(["-map_metadata".into(), inputs.to_string(), "-map_chapters".into(), inputs.to_string()]);
    }
    let whole = file("mp4");
    let out = command.args(maps).args(["-c:v", "copy", "-c:a", "aac", "-b:a", if heard.is_some() { "160k" } else { "96k" }, "-movflags", "+faststart", "-f", "mp4"]).arg(&whole).stdin(Stdio::null()).output().map_err(failed)?;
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

// ── Covering ────────────────────────────────────────────────────────────

/// A place of a film that is not to be seen, and when.
#[derive(Clone, Debug, PartialEq)]
pub struct Hidden {
    /// Seconds of the film.
    pub from: f64,
    pub until: f64,
    /// x, y, width, height in points of the film.
    pub place: [u32; 4],
}

/// Writes a second film in which these places are solid. The first one stays
/// as it is, and shows them still. Chapters and sound are kept as they are:
/// what is said or written there is not covered.
pub fn cover(film: &Path, to: &Path, hidden: &[Hidden]) -> Result<(), String> {
    if to.exists() {
        return Err(format!("There is a {} already, and it is left as it is. Give this one a name of its own, and keep the earlier one until this one is seen to be better.", to.display()));
    }
    let source = Source::open(film, &crate::Options::default(), None)?;
    let Some(sight) = &source.sight else { return Err(format!("{} has no pictures.", film.display())) };
    let boxes = boxes(hidden, (sight.w, sight.h), source.seconds)?;
    let how = Encoder::find()?;
    // Under another name until it is whole: half a film is not one.
    let whole = part(to, "mp4");
    if whole.exists() {
        return Err(format!("There is a {} already, and it is left as it is. Give this one a name of its own, and keep the earlier one until this one is seen to be better.", whole.display()));
    }
    let out = ffmpeg()
        .args(["-hide_banner", "-v", "error", "-n", "-protocol_whitelist", "file", "-i"])
        .arg(source.named())
        .args(["-map", "0:v:0", "-map", "0:a?", "-map_chapters", "0", "-vf", &boxes])
        .args(how.words())
        .args(["-pix_fmt", "yuv420p", "-c:a", "copy", "-movflags", "+faststart", "-f", "mp4"])
        .arg(&whole)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| not_started(&e, "this"))?;
    let failed = |why: &str| {
        let _ = std::fs::remove_file(&whole);
        format!("The places could not be covered, and there is no new film: {}.", why.trim_end_matches('.'))
    };
    if !out.status.success() {
        return Err(failed(String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("ffmpeg gave no reason")));
    }
    if to.exists() {
        return Err(failed("something else has its name by now"));
    }
    std::fs::rename(&whole, to).map_err(|e| failed(&e.to_string()))
}

/// The places as ffmpeg takes them, a little larger and longer than asked:
/// the colors of a point reach into its neighbors.
fn boxes(hidden: &[Hidden], (w, h): (u32, u32), seconds: f64) -> Result<String, String> {
    if hidden.is_empty() {
        return Err("Say what is to be covered: from when until when, and where.".into());
    }
    let mut out = Vec::new();
    for Hidden { from, until, place: [x, y, width, height] } in hidden {
        // One that covers nothing is a mistake somebody relies on.
        if !(from.is_finite() && until.is_finite() && *from >= 0.0 && from < until && *from < seconds) {
            return Err(format!("From {from} to {until} s is no time in this film: it is {seconds:.1} s long."));
        }
        let (right, bottom) = (x.saturating_add(*width), y.saturating_add(*height));
        if *width == 0 || *height == 0 || right > w || bottom > h {
            return Err(format!("{x}, {y}, {width}x{height} is no place in this film: its pictures are {w}x{h}."));
        }
        let (left, top) = (x.saturating_sub(4), y.saturating_sub(4));
        let (right, bottom) = ((right + 4).min(w), (bottom + 4).min(h));
        out.push(format!(
            "drawbox=x={left}:y={top}:w={}:h={}:color=black:t=fill:enable='between(t,{:.3},{:.3})'",
            right - left, bottom - top, (from - 0.25).max(0.0), until + 0.25
        ));
    }
    Ok(out.join(","))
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

    fn step(title: &str) -> Step {
        Step { title: title.into(), ..Step::default() }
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
        let film = Recording::begin(&path, drawn(|t| Look::New(Instant::now(), page(641, 361, 100, if t < 1.0 { [220, 30, 30] } else { [30, 160, 30] }))), None, false).unwrap();
        assert_eq!(film.size(), (640, 360));
        let tone: Vec<f32> = (0..16_000 * 3).map(|n| (n as f32 * 0.17).sin() * 0.5).collect();
        assert_eq!(film.chapter(Step { sound: Some((16_000, tone)), ..step("Red; then = green") }), Ok(Begun { at: 0.0, times: 1.0, uncaptioned: None }));
        std::thread::sleep(Duration::from_millis(1500));
        // Too early: the sentence takes three seconds.
        let second = film.chapter(step("Second\nstep")).unwrap().at;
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
        assert!(Recording::begin(&path, drawn(|_| Look::Same(Instant::now())), None, false).is_err_and(|why| why.contains("already")));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A computer that plays a pitch while `plays` says so, by the clock.
    struct Plays<F: Fn(f64) -> bool> {
        from: Instant,
        given: u64,
        plays: F,
    }

    impl<F: Fn(f64) -> bool> heard::Hears for Plays<F> {
        fn next(&mut self) -> Result<Vec<f32>, String> {
            std::thread::sleep(Duration::from_millis(20));
            // A tenth of a second is still on its way, as from a real one.
            let due = ((self.from.elapsed().as_secs_f64() - 0.1).max(0.0) * f64::from(HEARD)) as u64;
            let sound = (self.given..due).flat_map(|n| {
                let at = n as f64 / f64::from(HEARD);
                [if (self.plays)(at) { (at * 1000.0 * std::f64::consts::TAU).sin() as f32 * 0.3 } else { 0.0 }; 2]
            }).collect();
            self.given = due.max(self.given);
            Ok(sound)
        }
    }

    fn plays(from: Instant, plays: impl Fn(f64) -> bool + Send + 'static) -> Option<OpensSound> {
        Some(Box::new(move || Ok(Box::new(Plays { from, given: 0, plays }) as Box<dyn heard::Hears>)))
    }

    /// How strong a pitch is in each hundredth of a second of a film.
    fn pitch(path: &Path, hz: f64) -> Vec<f64> {
        let out = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(path).args(["-map", "0:a", "-ac", "1", "-ar", "48000", "-f", "s16le", "-c:a", "pcm_s16le", "pipe:1"]).output().unwrap();
        let samples: Vec<f64> = out.stdout.chunks_exact(2).map(|b| f64::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0).collect();
        samples.chunks_exact(480).map(|part| {
            let (re, im) = part.iter().enumerate().fold((0.0, 0.0), |(re, im), (n, s)| { let turn = n as f64 * hz * std::f64::consts::TAU / 48_000.0; (re + s * turn.cos(), im + s * turn.sin()) });
            2.0 * (re * re + im * im).sqrt() / part.len() as f64
        }).collect()
    }

    /// From when to when it is to be heard, in seconds.
    fn heard_at(strong: &[f64]) -> Vec<(f64, f64)> {
        let mut out: Vec<(f64, f64)> = Vec::new();
        for at in strong.iter().enumerate().filter(|(_, s)| **s > 0.03).map(|(n, _)| n as f64 / 100.0) {
            match out.last_mut() {
                Some((_, until)) if at - *until < 0.05 => *until = at + 0.01,
                _ => out.push((at, at + 0.01)),
            }
        }
        out
    }

    /// The square turns green in the moment the sound begins: so it is in the
    /// film, too, wherever that waited, and under a voice it is quieter.
    #[test]
    fn what_the_computer_plays_is_heard_where_it_was_played() {
        let Some(dir) = folder("played") else { return };
        let path = dir.join("played.mp4");
        let from = Instant::now();
        let now = move || from.elapsed().as_secs_f64();
        let on = |at: f64| (3.5..6.5).contains(&at);
        let source = drawn(move |_| { let at = now(); Look::New(Instant::now(), page(640, 360, 100, if on(at) { GREEN } else { RED })) });
        let film = Recording::begin_in((0, 0), &path, source, plays(from, on), Some(STILL), false).unwrap();
        assert_eq!(film.unheard(), None);
        let began = now();
        let says = |seconds: usize| Some((16_000, (0..16_000 * seconds).map(|n| (n as f32 * 300.0 * std::f32::consts::TAU / 16_000.0).sin() * 0.4).collect::<Vec<f32>>()));
        // Something is done before its sentence has said what.
        std::thread::sleep(Duration::from_secs_f64(2.5 - now()));
        let first = film.chapter(Step { sound: says(2), ..step("First") }).unwrap().at;
        std::thread::sleep(Duration::from_secs_f64(3.0 - now()));
        film.acts();
        std::thread::sleep(Duration::from_secs_f64(5.0 - now()));
        let second = film.chapter(Step { sound: says(1), ..step("Second") }).unwrap().at;
        std::thread::sleep(Duration::from_secs_f64(7.1 - now()));
        let done = film.end().unwrap();
        let (tone, voice) = (pitch(&path, 1000.0), pitch(&path, 300.0));
        let (all, sound) = (heard_at(&tone), done.sound.clone().unwrap());
        println!("began at {began:.2}, first at {first:.2}, second at {second:.2}, heard {all:?}, spoken {:?}, {done:?}", heard_at(&voice));
        let begins = all[0].0;
        assert!((first + LEADS + 0.3..first + LEADS + 0.9).contains(&begins), "after the beginning of the sentence, as what was done: {first} {begins}");
        assert!(near(color(&path, begins - 0.15, 140, 80), RED) && near(color(&path, begins + 0.15, 140, 80), GREEN), "picture and sound begin together");
        // All three seconds of it, and how loud: under a voice a quarter.
        let long: f64 = all.iter().map(|(from, until)| until - from).sum();
        assert!((long - 3.0).abs() < 0.15 && (sound.seconds - 3.0).abs() < 0.15 && sound.why.is_none(), "{long} {sound:?}");
        let level = |at: f64| tone[(at * 100.0) as usize];
        let (free, under) = (level(begins + 0.8), level(second + 0.5));
        assert!((free - 0.3).abs() < 0.05 && (under / free - 0.25).abs() < 0.06, "{free} {under}");
        assert!(voice[((second + 0.5) * 100.0) as usize] > 0.3, "the voice is as loud as ever");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is left beside it");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Nothing moves: what is heard is then what happens. It is whole, from
    /// its first moment on, and the silence around it is left out.
    #[test]
    fn what_is_heard_while_nothing_moves_is_no_standstill() {
        let Some(dir) = folder("hears") else { return };
        let (path, from) = (dir.join("still.mp4"), Instant::now());
        let film = Recording::begin_in((0, 0), &path, still(640, 360, RED), plays(from, |at| (6.0..7.5).contains(&at)), Some(STILL), false).unwrap();
        std::thread::sleep(Duration::from_secs_f64(11.0 - from.elapsed().as_secs_f64()));
        let done = film.end().unwrap();
        let all = heard_at(&pitch(&path, 1000.0));
        println!("heard {all:?}, {done:?}");
        assert!(all.len() == 1 && (all[0].1 - all[0].0 - 1.5).abs() < 0.06, "{all:?}");
        assert!(done.left_out > 3.5 && done.seconds < 7.5, "{done:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Where nothing is asked for, nothing is heard; where nothing can be
    /// heard, there is a film all the same, and it says why.
    #[test]
    fn a_film_without_the_computers_sound_has_none_and_says_why() {
        let Some(dir) = folder("silent") else { return };
        let none: Option<OpensSound> = Some(Box::new(|| Err("no sound server is running".into())));
        for (name, hears, why) in [("a.mp4", None, None), ("b.mp4", none, Some("no sound server is running")), ("c.mp4", plays(Instant::now(), |_| false), None)] {
            let asked = hears.is_some();
            let film = Recording::begin_in((0, 0), &dir.join(name), still(640, 360, RED), hears, None, false).unwrap();
            assert_eq!(film.unheard(), why);
            std::thread::sleep(Duration::from_millis(300));
            let done = film.end().unwrap();
            assert_eq!(done.sound, asked.then(|| Sound { seconds: 0.0, why: why.map(str::to_string) }));
            assert_eq!(told(&done.path)["streams"].as_array().unwrap().len(), 1, "{name}");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn at(source: Opens) -> Option<Looking> {
        Some(Looking::at(source).unwrap())
    }

    /// A page that stays as it is.
    fn still(w: u32, h: u32, color: [u8; 3]) -> Opens {
        drawn(move |_| Look::New(Instant::now(), page(w, h, 100, color)))
    }

    const RED: [u8; 3] = [220, 30, 30];
    const GREEN: [u8; 3] = [30, 160, 30];
    const BLUE: [u8; 3] = [40, 60, 210];

    #[test]
    fn a_film_goes_from_one_source_to_another_in_the_middle_of_a_chapter_and_back() {
        let Some(dir) = folder("sources") else { return };
        let path = dir.join("several.mp4");
        let film = Recording::begin(&path, still(640, 360, RED), Some(STILL), true).unwrap();
        let whole = film.size();
        assert_eq!(film.picture(), (640, 360));
        let tone = || Some((16_000, (0..16_000 * 4).map(|n| (n as f32 * 0.17).sin() * 0.5).collect::<Vec<f32>>()));
        film.chapter(Step { sound: tone(), ..step("The first") }).unwrap();
        std::thread::sleep(Duration::from_millis(1_200));
        // In the middle of the sentence, one of another shape.
        let second = film.shows(step(""), at(still(300, 720, GREEN)), false).unwrap().at;
        assert!((0.9..2.5).contains(&second), "{second}");
        std::thread::sleep(Duration::from_millis(300));
        // One that cannot be seen changes nothing, and a place outside neither.
        assert!(Looking::at(drawn(|_| Look::Unseen(Instant::now(), "its window is minimised".into()))).is_err_and(|why| why.contains("minimised")));
        let beside = Step { marks: vec![Mark { kind: meccha_pixels::mark::Kind::Box, at: Place::new(5_000.0, 0.0, 10.0, 10.0), text: String::new(), color: None, times: None, snug: false }], ..step("") };
        assert!(film.shows(beside, at(still(640, 360, BLUE)), false).is_err());
        // With a chapter: after the sentence, which goes on over the change.
        let third = film.shows(Step { least: 2.0, ..step("The third") }, at(still(1280, 720, BLUE)), true).unwrap().at;
        assert!((4.0..4.8).contains(&third), "{third}");
        let back = film.shows(Step { least: 2.0, ..step("Back") }, at(still(640, 360, RED)), true).unwrap().at;
        let done = film.end().unwrap();
        println!("{second} {third} {back} {done:?}");
        assert_eq!((done.size, done.chapters.len(), done.over, done.unseen), (whole, 3, None, vec![]));
        // Half as large it is 150 wide and in the middle, with a quiet ground
        // beside it: at 245, and its square from 50 to 90.
        for (from, until, place, is) in [(0.1, second, (140, 80), RED), (second, third, (315, 40), GREEN), (third, back, (70, 40), BLUE), (back, done.seconds, (140, 80), RED)] {
            for when in [from + 0.1, (from + until) / 2.0, until - 0.12] {
                let found = color(&path, when, place.0, place.1);
                assert!(near(found, is), "{when}: {found:?}, not {is:?}");
            }
        }
        assert!(near(color(&path, (second + third) / 2.0, 40, 180), EDGE.0));
        // The sentence is heard on both sides of the change.
        for from in [second - 0.4, second + 0.1] {
            let out = Command::new("ffmpeg").args(["-v", "error", "-ss", &from.to_string(), "-t", "0.3", "-i"]).arg(&path).args(["-map", "0:a", "-f", "s16le", "-c:a", "pcm_s16le", "pipe:1"]).output().unwrap();
            assert!(out.stdout.chunks_exact(2).any(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs() > 8_000), "{from}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_film_outlives_what_it_showed_and_goes_on_with_something_else() {
        let Some(dir) = folder("outlives") else { return };
        let path = dir.join("closed.mp4");
        let closes = drawn(|t| if t < 0.8 { Look::New(Instant::now(), page(640, 360, 100, RED)) } else { Look::Gone("its window was closed".into()) });
        let film = Recording::begin(&path, closes, Some(STILL), false).unwrap();
        film.chapter(Step { least: 1.0, ..step("It closes") }).unwrap();
        std::thread::sleep(Duration::from_millis(1_500));
        // The last picture stands until then.
        let next = film.shows(Step { least: 1.0, ..step("The next") }, at(still(640, 360, GREEN)), true).unwrap().at;
        std::thread::sleep(Duration::from_millis(500));
        let done = film.end().unwrap();
        println!("{next} {done:?}");
        assert!(done.over.is_none() && done.chapters.len() == 2);
        for (when, is) in [(next - 0.12, RED), (next + 0.1, GREEN), (done.seconds - 0.2, GREEN)] {
            let found = color(&path, when, 140, 80);
            assert!(near(found, is), "{when}: {found:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn several_lie_side_by_side_and_one_that_goes_leaves_the_others() {
        // Side by side, and wide ones one under the other.
        let (size, places, times) = rows(&[(640, 480), (320, 480)], (1280, 720));
        assert_eq!((size, times, places), ((972, 480), 1.0, vec![Place::new(0.0, 0.0, 640.0, 480.0), Place::new(652.0, 0.0, 320.0, 480.0)]));
        let (size, places, _) = rows(&[(1200, 300), (1200, 300)], (1200, 800));
        assert_eq!((size, places[1]), ((1200, 612), Place::new(0.0, 312.0, 1200.0, 300.0)));
        for count in 1..7 {
            let (size, places, _) = rows(&vec![(1920, 1080); count], (1280, 800));
            assert!(size.0 <= 1280 && size.1 <= 800 && places.iter().all(|p| p.within(&all(size)) == *p && p.w > 250.0), "{count}: {size:?} {places:?}");
        }
        let goes = drawn(|t| if t < 1.0 { Look::New(Instant::now(), page(200, 200, 100, GREEN)) } else { Look::Gone("closed".into()) });
        let (opens, lies) = beside(vec![("one".into(), still(200, 200, RED)), ("two".into(), goes)], Some((640, 360)));
        let mut both = Looking::at(opens).unwrap();
        assert_eq!((both.size(), lies.lock().unwrap().places[1]), ((412, 200), Place::new(212.0, 0.0, 200.0, 200.0)));
        assert_eq!((both.image.get_pixel(140, 80).0, both.image.get_pixel(212 + 140, 80).0, both.image.get_pixel(206, 80).0), (RED, GREEN, EDGE.0));
        let until = Instant::now() + Duration::from_secs(10);
        while both.size().0 != 200 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(both.newest(), None, "the other one goes on");
        }
        assert_eq!((both.size(), lies.lock().unwrap().places[1].w), ((200, 200), 0.0));
        // Which one cannot be seen is said.
        let (opens, _) = beside(vec![("one".into(), still(200, 200, RED)), ("two".into(), drawn(|_| Look::Unseen(Instant::now(), "covered".into())))], None);
        assert!(Looking::at(opens).is_err_and(|why| why.contains("two: ") && why.contains("covered")));
    }

    // What is larger than the film is small in it, but not blurred when it is
    // shown close.
    #[test]
    fn what_is_larger_than_the_film_is_sharp_when_it_is_shown_close() {
        let lines = RgbImage::from_fn(1600, 800, |x, y| if x / 2 % 2 == 0 { Rgb([(y / 4) as u8, 0, 0]) } else { Rgb([(y / 4) as u8, 255, 255]) });
        let now = Now::of(lines, (400, 300));
        assert_eq!((now.came, now.image.dimensions()), ((1600, 800), (400, 300)));
        // It is 400 by 200, from 50 down: a quarter of it, four times as large.
        let near = now.near(&Place::new(100.0, 100.0, 100.0, 75.0), false);
        let row: Vec<u8> = (0..8).map(|x| near.get_pixel(x, 10).0[1]).collect();
        assert!(row.iter().all(|v| *v < 20 || *v > 235) && row.contains(&255), "{row:?}");
        assert!(near.get_pixel(0, 150).0[0].abs_diff(((100.0 + 37.5 - 50.0) * 4.0 / 4.0) as u8) < 3, "{:?}", near.get_pixel(0, 150));
        // Beyond its edge is the quiet ground.
        let edge = now.near(&Place::new(0.0, 0.0, 200.0, 150.0), false);
        assert_eq!((edge.get_pixel(20, 20).0, edge.get_pixel(20, 99).0), (EDGE.0, EDGE.0));
        assert_ne!(edge.get_pixel(20, 102).0, EDGE.0);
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
        }), Some(1.0), false).unwrap();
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
    fn a_covered_place_is_gone_from_the_new_film_and_only_there() {
        let Some(dir) = folder("cover") else { return };
        let (first, second) = (dir.join("first.mp4"), dir.join("second.mp4"));
        let film = Recording::begin(&first, drawn(|_| Look::New(Instant::now(), page(640, 360, 100, [220, 30, 30]))), None, false).unwrap();
        // Three seconds, and no sound.
        film.chapter(Step { least: 3.0, ..step("All of it") }).unwrap();
        let done = film.end().unwrap();
        assert!((3.0..4.5).contains(&done.seconds), "{done:?}");
        cover(&first, &second, &[Hidden { from: 1.5, until: 2.0, place: [100, 40, 80, 80] }]).unwrap();
        // The square is there before and after, and black in between, also
        // at its edges.
        for (when, x, y, seen) in [(0.5, 140, 80, [220, 30, 30]), (1.7, 140, 80, [0; 3]), (1.7, 101, 41, [0; 3]), (1.7, 178, 118, [0; 3]), (1.7, 400, 80, [240; 3]), (2.8, 140, 80, [220, 30, 30])] {
            let is = color(&second, when, x, y);
            assert!(near(is, seen), "{when} {x} {y} {is:?}");
        }
        assert!(near(color(&first, 1.7, 140, 80), [220, 30, 30]), "the first one stays");
        let all = told(&second);
        assert_eq!((all["chapters"][0]["tags"]["title"].as_str(), all["streams"].as_array().unwrap().iter().filter(|s| s["codec_type"] == "audio").count()), (Some("All of it"), 0));
        assert!(cover(&first, &second, &[Hidden { from: 0.0, until: 1.0, place: [0, 0, 9, 9] }]).is_err_and(|why| why.contains("already")));
        // One that would cover nothing is refused, and leaves no film.
        let third = dir.join("third.mp4");
        for (from, until, place) in [(60.0, 61.0, [0, 0, 9, 9]), (2.0, 1.0, [0, 0, 9, 9]), (0.0, 1.0, [636, 0, 9, 9]), (0.0, 1.0, [5, 5, 0, 9])] {
            assert!(cover(&first, &third, &[Hidden { from, until, place }]).is_err() && !third.exists());
        }
        assert!(cover(&first, &third, &[]).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    // The hands do it a moment after the chapter was called for, and its
    // sentence takes three seconds.
    #[test]
    fn what_is_done_is_seen_while_it_is_spoken_of_and_after_the_pointer_went_there() {
        let Some(dir) = folder("after") else { return };
        let path = dir.join("after.mp4");
        let done_it = Arc::new(AtomicBool::new(false));
        let there = done_it.clone();
        let film = Recording::begin(&path, drawn(move |_| {
            let mut now = page(640, 360, 500, if there.load(Ordering::SeqCst) { [30, 160, 30] } else { [220, 30, 30] });
            now.pixels_mut().filter(|p| p.0 == [240; 3]).for_each(|p| p.0 = [90; 3]);
            Look::New(Instant::now(), now)
        }), Some(STILL), false).unwrap();
        let tone: Vec<f32> = (0..48_000).map(|n| (n as f32 * 0.17).sin() * 0.5).collect();
        let begun = film.chapter(Step { sound: Some((16_000, tone)), ..step("Press it") }).unwrap().at;
        film.pointer(520, 90, false);
        done_it.store(true, Ordering::SeqCst);
        film.pointer(520, 90, true);
        std::thread::sleep(Duration::from_millis(400));
        // It is known at once, and shown when it had its time.
        let next = film.chapter(step("Next")).unwrap().at;
        film.pointer(60, 300, false);
        std::thread::sleep(Duration::from_millis(400));
        let done = film.end().unwrap();
        println!("{begun} {next} {done:?}");
        assert!(next >= begun + 3.0 + BREATH && next >= begun + LEADS + GOES + RING_BEFORE + RESULT && next < begun + 6.0, "{begun} {next}");
        let square = |second: f64| color(&path, second, 570, 50);
        assert!(near(square(begun + LEADS - 0.1), [220, 30, 30]) && near(square(next - 0.1), [30, 160, 30]), "{:?} {:?}", square(begun + LEADS - 0.1), square(next - 0.1));
        // It lights up first.
        let light = square(begun + LEADS + GOES + GOES_FAR + RING_BEFORE + 0.1);
        assert!(!near(light, [220, 30, 30]) && !near(light, [30, 160, 30]), "{light:?}");
        // Inside the arrow, a little below its tip: it stays, then it goes.
        let white = |second: f64, x: u32, y: u32| color(&path, second, x + 3, y + 8).iter().all(|c| *c > 200);
        assert!(white(next - 0.2, 520, 90) && !white(next - 0.2, 60, 300));
        assert!(white(done.seconds - 0.2, 60, 300) && !white(done.seconds - 0.2, 520, 90));
        let _ = std::fs::remove_dir_all(dir);
    }

    // Five presses in one second, and each makes something else of it.
    #[test]
    fn what_comes_of_each_of_several_quick_presses_is_seen_and_what_moves_by_itself_waits_for_none() {
        let Some(dir) = folder("quick") else { return };
        let path = dir.join("quick.mp4");
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let there = count.clone();
        const SHADES: [[u8; 3]; 6] = [[200, 30, 30], [30, 160, 30], [30, 30, 200], [60, 60, 60], [20, 160, 180], [160, 30, 160]];
        let film = Recording::begin(&path, drawn(move |_| Look::New(Instant::now(), page(640, 360, 100, SHADES[there.load(Ordering::SeqCst)]))), Some(STILL), false).unwrap();
        let begun = film.chapter(step("Press")).unwrap().at;
        for n in 1..SHADES.len() {
            film.pointer(520, 90, true);
            std::thread::sleep(Duration::from_millis(30));
            count.store(n, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(170));
        }
        let done = film.end().unwrap();
        println!("{begun} {done:?}");
        // How long each of them stands.
        let mut stood = [0.0; 6];
        let mut at = begun;
        while at < done.seconds - 0.05 {
            let is = color(&path, at, 170, 50);
            // It lights up at first, and is nearest to itself even then.
            let far = |shade: &[u8; 3]| is.iter().zip(shade).map(|(a, b)| i32::from(a.abs_diff(*b)).pow(2)).sum::<i32>();
            let n = (0..SHADES.len()).min_by_key(|n| far(&SHADES[*n])).unwrap();
            stood[n] += 0.2;
            at += 0.2;
        }
        println!("{stood:?}");
        assert!(stood[1..].iter().all(|s| *s >= 0.5), "{stood:?}");
        assert!(done.seconds < 15.0);

        let (path, mut n) = (dir.join("moves.mp4"), 0);
        let film = Recording::begin(&path, drawn(move |_| {
            n += 1;
            Look::New(Instant::now(), page(640, 360, n * 12 % 560, [200, 30, 30]))
        }), Some(STILL), false).unwrap();
        std::thread::sleep(Duration::from_millis(3500));
        for _ in 0..8 {
            film.pointer(520, 90, true);
            std::thread::sleep(Duration::from_millis(200));
        }
        let done = film.end().unwrap();
        println!("{done:?}");
        assert!(done.held < 4.0, "{done:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    // The sentence before is long and a still: writing it takes its time, and
    // what happens in the next chapter is where it happened all the same.
    #[test]
    fn a_film_looks_on_while_it_writes() {
        let Some(dir) = folder("looks-on") else { return };
        let path = dir.join("on.mp4");
        let pressed = Arc::new(AtomicBool::new(false));
        let there = pressed.clone();
        let film = Recording::begin(&path, drawn(move |_| Look::New(Instant::now(), page(1920, 1080, 100, if there.load(Ordering::SeqCst) { [30, 160, 30] } else { [200, 30, 30] }))), Some(STILL), false).unwrap();
        film.chapter(Step { least: 12.0, ..step("Long") }).unwrap();
        let asked = Instant::now();
        let next = film.chapter(Step { least: 5.0, ..step("Next") }).unwrap().at;
        let waited = asked.elapsed();
        std::thread::sleep(Duration::from_millis(1000));
        pressed.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(500));
        let done = film.end().unwrap();
        println!("waited {waited:?}, next at {next}: {done:?}");
        assert!(next >= 12.0 && waited < Duration::from_millis(1500), "{waited:?}");
        assert!(near(color(&path, next + 0.5, 170, 50), [200, 30, 30]) && near(color(&path, next + 3.0, 170, 50), [30, 160, 30]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_chapter_goes_close_marks_it_and_the_next_one_comes_back() {
        let Some(dir) = folder("close") else { return };
        let path = dir.join("close.mp4");
        let film = Recording::begin(&path, drawn(|_| Look::New(Instant::now(), page(640, 360, 100, [30, 30, 200]))), Some(STILL), true).unwrap();
        assert_eq!(film.size(), (640, 408), "with the strip under it");
        // Said in a picture of half the size.
        let place = Place::new(50.0, 20.0, 40.0, 40.0);
        let ring = |at: Place, text: &str| Mark { kind: meccha_pixels::mark::Kind::Box, at, text: text.into(), color: None, times: None, snug: false };
        let close = Step { least: 3.0, close: Some(place), marks: vec![ring(place, "")], seen: Some((320, 180)), ..step("Close") };
        // What cannot be shown does not begin, and the film goes on.
        for (seen, at, why) in [((180, 320), place, "another part"), ((320, 180), Place::new(400.0, 20.0, 40.0, 40.0), "not in the picture")] {
            assert!(film.chapter(Step { seen: Some(seen), close: Some(at), ..close.clone() }).is_err_and(|e| e.contains(why)));
        }
        let begun = film.chapter(close).unwrap();
        assert!((begun.times - 640.0 / ACROSS).abs() < 0.01, "{}", begun.times);
        film.pointer(600, 300, true);
        let back = film.chapter(Step { least: 2.0, ..step("Back") }).unwrap();
        assert_eq!(back.times, 1.0);
        let done = film.end().unwrap();
        println!("{begun:?} {back:?} {done:?}");
        // 220, 140 is in the square only while it is close, and 141, 140 on
        // the line around it.
        let (near_it, away) = (begun.at + 2.0, back.at + 1.5);
        assert!(near(color(&path, near_it, 220, 140), [30, 30, 200]) && near(color(&path, away, 220, 140), [240; 3]));
        let row: Vec<[u8; 3]> = (130..150).map(|x| color(&path, near_it, x, 140)).collect();
        assert!(row.iter().any(|c| c[0] > c[1].saturating_add(50) && c[0] > c[2].saturating_add(30)), "{row:?}");
        assert_eq!(done.outside.len(), 1, "what was pressed was not to be seen");
        assert_eq!(done.chapters.len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_place_is_the_same_place_in_a_film_of_another_size() {
        assert_eq!(placed((10.0, 20.0), (641, 361), (640, 360)), (10.0, 20.0));
        // Half as large, and in the middle.
        assert_eq!(placed((100.0, 40.0), (1000, 200), (500, 400)), (50.0, 170.0));
        // Smaller than the film.
        assert_eq!(placed((0.0, 0.0), (300, 200), (500, 400)), (100.0, 100.0));
        let mut image = RgbImage::from_pixel(200, 100, Rgb([120, 120, 200]));
        Pointer { ring: Some(((2.0, 2.0), 1.0)), ..Pointer::there((195.0, 95.0)) }.draw(&mut image, 0.0, &all((200, 100)));
        assert!(image.pixels().any(|p| p.0 == [20, 20, 20]) && image.pixels().any(|p| p.0 == [235, 90, 30]));
        // Close, and never beyond the edge.
        let place = Place::new(1_840.0, 10.0, 80.0, 40.0);
        let some = views(&place, &all((1920, 1080)), all((1920, 1080)), (1920, 1080));
        assert!(some[0].y == 0.0 && (some[0].w * CLOSEST - 1920.0).abs() < 0.1, "{some:?}");
        for view in &some {
            assert!(view.x + view.w <= 1920.1 && view.y + view.h <= 1080.1 && (place.within(view).w - place.w).abs() < 0.1 && (place.within(view).h - place.h).abs() < 0.1, "{view:?}");
        }
        assert_eq!(views(&Place::new(0.0, 100.0, 640.0, 20.0), &all((640, 360)), all((640, 360)), (640, 360)), [all((640, 360))]);
    }

    #[test]
    fn a_picture_shown_larger_is_that_part_of_it() {
        let image = page(640, 360, 100, [30, 30, 200]);
        let view = Place::new(100.0, 40.0, 80.0, 45.0);
        let out = larger(&image, &view);
        assert_eq!(out.dimensions(), (640, 360));
        assert!(near(out.get_pixel(320, 180).0, [30, 30, 200]) && near(out.get_pixel(10, 10).0, [30, 30, 200]));
        assert!(larger(&image, &all((640, 360))) == image);
        // Lines stay lines, and the ground beside a window is not in it.
        let lines = RgbImage::from_fn(640, 360, |x, _| Rgb(if x < 160 { [255, 0, 0] } else if x % 8 < 4 { [0; 3] } else { [250; 3] }));
        let twice = larger(&lines, &Place::new(160.0, 90.0, 320.0, 180.0));
        let row: Vec<[u8; 3]> = (0..640).map(|x| twice.get_pixel(x, 100).0).collect();
        assert!(row.iter().all(|c| c[0] == c[1]), "nothing red: {:?}", &row[..6]);
        assert!((0..640).filter(|x| x % 16 == 4).all(|x| row[x][0] < 8) && (0..640).filter(|x| x % 16 == 12).all(|x| row[x][0] > 242), "{:?}", &row[..32]);
    }

    /// A form as a program or a page draws it: fields with a word in them, on
    /// light ground or dark.
    struct Form(RgbImage, bool);

    impl Form {
        fn new(dark: bool) -> Form {
            Form(RgbImage::from_pixel(760, 520, Rgb(if dark { [52; 3] } else { [246; 3] })), dark)
        }

        fn block(mut self, x: u32, y: u32, w: u32, h: u32) -> Form {
            imageops::replace(&mut self.0, &RgbImage::from_pixel(w, h, Rgb(if self.1 { [225; 3] } else { [30; 3] })), i64::from(x), i64::from(y));
            self
        }

        fn words(self, x: u32, y: u32, letters: u32) -> Form {
            (0..letters).fold(self, |form, n| form.block(x + n * 7, y, 2, 10))
        }

        fn frame(self, x: u32, y: u32, w: u32, h: u32) -> Form {
            self.block(x, y, w, 1).block(x, y + h - 1, w, 1).block(x, y, 1, h).block(x + w - 1, y, 1, h)
        }

        /// Three fields, each named to its left, and a button.
        fn fields(dark: bool) -> Form {
            [(24, 16), (66, 7), (108, 12)].into_iter().fold(Form::new(dark), |form, (y, letters)| form.words(14, y, letters).frame(146, y - 10, 304, 34)).frame(14, 212, 122, 34).words(30, 224, 12)
        }
    }

    #[test]
    fn what_changed_apart_stays_apart_and_only_what_belongs_to_the_act_lights_up() {
        for dark in [false, true] {
            let form = || Form::fields(dark);
            let (before, box_at) = (form().block(155, 22, 1, 17).0, (298.0, 193.0));
            // A caret goes in the first field while a box is ticked below: the
            // pointer is in the middle of its row, far to the right of it.
            let ticked = form().block(150, 185, 16, 16);
            assert_eq!(came_of(&before, &ticked.0, box_at), Some(Place::new(147.0, 182.0, 22.0, 22.0)), "{dark}");
            // The line around the field above, that is no longer chosen, is nearer.
            let framed = form().block(150, 185, 16, 16).frame(142, 138, 312, 34);
            assert_eq!(came_of(&before, &framed.0, box_at), Some(Place::new(147.0, 182.0, 22.0, 22.0)), "{dark}");
            // A caret alone is nothing, and so is nothing.
            assert_eq!((came_of(&before, &form().0, box_at), came_of(&before, &before, box_at)), (None, None));
            // Of all that a button changes, what appears nearest to it.
            let filled = form().words(155, 20, 3).words(155, 62, 10).0;
            let saved = form().words(15, 256, 10).words(14, 290, 30).0;
            let place = came_of(&filled, &saved, (75.0, 229.0)).unwrap();
            assert!(place.y > 250.0 && place.y + place.h < 285.0 && place.w < 90.0, "{dark} {place:?}");
            // A whole new page has nothing to point out.
            let page = (0..30).fold(Form::new(dark), |form, n| form.words(20, 20 + n * 16, 60)).0;
            let blocks = (0..5).flat_map(|x| (0..4).map(move |y| (x, y))).fold(Form::new(dark), |form, (x, y)| form.words(20 + x * 150, 20 + y * 120, 6)).0;
            assert_eq!((came_of(&before, &page, box_at), came_of(&before, &blocks, box_at)), (None, None), "{dark}");
        }
    }

    /// A film that has begun with this picture.
    fn making(dir: &Path, first: &RgbImage) -> Making {
        Making::new(&dir.join("form.mp4"), Encoder::find().unwrap(), first, (0, 0), Some(STILL), false).unwrap()
    }

    // What a click brings is read before the rest of its time is left out.
    #[test]
    fn a_page_stands_as_long_as_there_is_to_read_in_it() {
        let Some(dir) = folder("reads") else { return };
        for dark in [false, true] {
            let first = Form::new(dark).words(20, 20, 8).0;
            let full = (0..30).fold(Form::new(dark), |form, n| form.words(20, 20 + n * 16, 60)).0;
            let line = Form::new(dark).words(20, 20, 8).words(20, 120, 20).0;
            let plain = RgbImage::from_pixel(first.width(), first.height(), Rgb([60, 120, 60]));
            assert!((to_read(&first, &full), to_read(&first, &plain), to_read(&full, &full)) == (1.0, 0.0, 0.0), "{dark}");
            let stands = |parts: &[&RgbImage]| {
                let mut film = making(&dir, &first);
                let passes = |film: &mut Making, times: usize| (0..times).for_each(|_| film.goes_on(0.1).unwrap());
                passes(&mut film, 10);
                film.waits().unwrap();
                let from = film.at();
                for part in parts {
                    passes(&mut film, 1);
                    film.shows((*part).clone());
                }
                passes(&mut film, 90);
                let stood = film.at() - from;
                film.throw_away();
                stood
            };
            let (one, much, in_parts, color) = (stands(&[&line]), stands(&[&full]), stands(&[&line, &full]), stands(&[&plain]));
            println!("{dark}: a line {one:.1} s, a page {much:.1} s, one in parts {in_parts:.1} s, a color {color:.1} s");
            assert!(color < STILL + 0.4 && one < STILL + 1.4 && one >= color, "{dark} {color} {one}");
            assert!([much, in_parts].iter().all(|s| (STILL + READS - 0.2..STILL + READS + 0.6).contains(s)), "{dark} {much} {in_parts}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_field_is_shown_with_its_name_and_what_is_written_lies_free_beside_it() {
        let Some(dir) = folder("form") else { return };
        for dark in [false, true] {
            let form = Form::fields(dark).0;
            let film = making(&dir, &form);
            // Hardly closer is not closer.
            assert_eq!(views(&Place::new(20.0, 100.0, 600.0, 34.0), &all((760, 520)), all((760, 520)), (760, 520)), [all((760, 520))]);
            let field = Place::new(146.0, 56.0, 304.0, 34.0);
            let label = |kind, at, text: &str| Mark { kind, at, text: text.into(), color: None, times: None, snug: false };
            let shows = film.fits(&Step { close: Some(field), marks: vec![label(meccha_pixels::mark::Kind::Label, field, "DD.MM.YYYY")], ..step("Arrival") }, &film.now);
            film.throw_away();
            let shows = match shows {
                Err(why) if why.contains("font") => return println!("skipped: {why}"),
                shows => shows.unwrap(),
            };
            let times = 760.0 / shows.view.w;
            assert!(shows.view.x <= 14.0 && shows.view.x + shows.view.w >= 450.0 && (CLOSE..2.0).contains(&times), "{dark} {:?}", shows.view);
            let laid = shows.marks.unwrap();
            let lies = laid.plan.lies()[0];
            println!("{dark}: {times:.2} times, {lies:?}");
            assert!(laid.plan.clear, "{dark} {lies:?}");
            // Nothing stands where it is written.
            assert_eq!(Ink::of(&laid.bare).share(&lies), 0.0, "{dark} {lies:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    // A window smaller than the film lies in the middle of a dark ground.
    #[test]
    fn what_is_shown_close_fills_the_picture_as_far_as_it_reaches() {
        let size = (1280, 800);
        let Some(dir) = folder("fills") else { return };
        let film = making(&dir, &RgbImage::from_pixel(size.0, size.1, Rgb([246; 3])));
        let close = |at, one, seen| Step { close: Some(at), one, seen: Some(seen), ..step("Close") };
        // The first field of the form, at its top, with its name to the left.
        let now = Now::of(Form::fields(false).0, size);
        let field = film.fits(&close(Place::new(146.0, 14.0, 304.0, 34.0), None, (760, 520)), &now);
        // A window that is narrower than what is shown, but higher.
        let narrow = film.fits(&close(Place::new(20.0, 20.0, 100.0, 30.0), None, (300, 520)), &Now::of(RgbImage::from_pixel(300, 520, Rgb([246; 3])), size));
        // One of two that lie side by side.
        let right = Place::new(700.0, 100.0, 560.0, 600.0);
        let beside = film.fits(&close(Place::new(710.0, 110.0, 80.0, 30.0), Some(right), size), &film.now);
        film.throw_away();
        let _ = std::fs::remove_dir_all(dir);
        let (field, narrow, beside) = (field.unwrap(), narrow.unwrap(), beside.unwrap());
        assert_eq!((field.view.x, field.view.y, field.lies), (260.0, 140.0, Place::new(260.0, 140.0, 760.0, 520.0)));
        assert!(field.view.w < 560.0, "{:?}", field.view);
        let near = now.near(&field.view, false);
        assert!(near.enumerate_pixels().filter(|(x, y, _)| [0, size.0 - 1].contains(x) || [0, size.1 - 1].contains(y)).all(|(_, _, p)| p.0[0] > 200), "ground at an edge");
        assert_eq!((narrow.view.x + narrow.view.w / 2.0, narrow.view.y), (640.0, 140.0), "{:?}", narrow.view);
        assert_eq!((beside.view.x, beside.view.y), (700.0, 100.0), "{:?}", beside.view);
        // At the other end of it, too.
        let last = views(&Place::new(1_000.0, 640.0, 20.0, 20.0), &field.lies, rest(&field.lies, size), size)[0];
        assert_eq!((last.x + last.w, last.y + last.h), (1020.0, 660.0));
        // And on the way there and back, without a jump.
        for (from, to, lies) in [
            (rest(&field.lies, size), field.view, (field.lies, field.lies)),
            (field.view, rest(&field.lies, size), (field.lies, field.lies)),
            (rest(&narrow.lies, size), narrow.view, (narrow.lies, narrow.lies)),
            (beside.view, all(size), (right, all(size))),
        ] {
            let way = Close { from, to, lies, size, since: 0.0, until: 1.0 };
            let mut before = from;
            for n in 0..=200 {
                let at = f64::from(n) / 200.0;
                let (view, lies) = (way.at(at), way.lies(at));
                for (x, w, from, is, most) in [(view.x, view.w, lies.x, lies.w, 1280.0), (view.y, view.h, lies.y, lies.h, 800.0)] {
                    let (left, right) = (from - x, x + w - from - is);
                    let good = if is >= w { left < 0.01 && right < 0.01 } else { (left - right).abs() < 0.01 || x < 0.01 || x + w > most - 0.01 };
                    assert!(good && x > -0.01 && x + w < most + 0.01, "{at} {view:?} in {lies:?}");
                }
                assert!((view.x - before.x).abs() < 12.0 && (view.y - before.y).abs() < 12.0, "{at} {before:?} {view:?}");
                before = view;
            }
            assert_eq!(way.at(0.0), from);
        }
    }

    // What comes first may be a small dialog: the film is made for what comes
    // after it, and each is as large in it as it can be.
    #[test]
    fn a_film_has_room_for_what_is_larger_than_its_first_picture() {
        let size = (1280, 800);
        // Twice as large at most, whole, and in the middle.
        let shown = |came| rest(&lies(came, size), size);
        assert_eq!([shown((420, 160)), shown((640, 400)), shown((960, 600)), shown((1280, 800)), shown((1250, 500)), shown((2560, 800))], [Place::new(320.0, 200.0, 640.0, 400.0), Place::new(320.0, 200.0, 640.0, 400.0), Place::new(160.0, 100.0, 960.0, 600.0), all(size), all(size), all(size)]);
        let Some(dir) = folder("room") else { return };
        let path = dir.join("room.mp4");
        // It grows while it is filmed, and is whole then too.
        let grows = drawn(|t| Look::New(Instant::now(), if t < 1.0 { page(320, 200, 100, RED) } else { page(960, 600, 800, RED) }));
        let film = Recording::begin_in(size, &path, grows, None, None, false).unwrap();
        assert_eq!(film.picture(), size);
        std::thread::sleep(Duration::from_millis(2_000));
        let desktop = film.shows(step(""), at(still(1280, 800, GREEN)), false).unwrap().at;
        std::thread::sleep(Duration::from_millis(700));
        let small = film.shows(step(""), at(still(320, 200, BLUE)), false).unwrap().at;
        std::thread::sleep(Duration::from_millis(700));
        let done = film.end().unwrap();
        println!("{desktop} {small} {done:?}");
        // The square is from 100, 50 to 180, 90 of the page, or from 800 on.
        let edge = |when: f64, x: u32, y: u32| color(&path, when, x, y);
        assert!(near(edge(0.3, 320 + 250, 200 + 130), RED) && near(edge(0.3, 200, 400), EDGE.0), "{:?}", edge(0.3, 570, 330));
        let grown = desktop - 0.2;
        assert!(near(edge(grown, (840.0 * 1280.0 / 960.0) as u32, 93), RED) && !near(edge(grown, 200, 400), EDGE.0), "{:?}", edge(grown, 1120, 93));
        assert!(near(edge(desktop + 0.3, 140, 70), GREEN) && near(edge(small + 0.4, 570, 330), BLUE) && near(edge(small + 0.4, 1200, 400), EDGE.0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_mark_goes_when_something_new_appears_under_it_and_the_others_stay() {
        let Some(dir) = folder("goes") else { return };
        for dark in [false, true] {
            let film = making(&dir, &Form::fields(dark).0);
            let mark = |kind, at| Mark { kind, at, text: String::new(), color: None, times: None, snug: false };
            let (row, button) = (Place::new(146.0, 98.0, 304.0, 34.0), Place::new(14.0, 212.0, 122.0, 34.0));
            let shows = film.fits(&Step { marks: vec![mark(meccha_pixels::mark::Kind::Arrow, button), mark(meccha_pixels::mark::Kind::Box, row)], ..step("Save") }, &film.now).unwrap();
            film.throw_away();
            let laid = shows.marks.unwrap();
            let arrow = laid.plan.lies()[0];
            assert!(arrow.y + arrow.h / 2.0 < button.y, "what comes of it appears below: {arrow:?}");
            // A caret where the arrow is, and words in the field inside the box.
            let (x, y) = (arrow.x + arrow.w / 2.0, arrow.y + arrow.h / 2.0);
            let typed = Form::fields(dark).words(155, 104, 5).block(x as u32, y as u32 - 8, 1, 17).0;
            assert_eq!(laid.still(&typed), [true, true], "{dark}");
            let under = Form::fields(dark).block(arrow.x as u32, arrow.y as u32, arrow.w as u32, arrow.h as u32).0;
            assert_eq!(laid.still(&under), [false, true], "{dark}");
            assert_eq!(laid.still(&Form::fields(dark).0), [true, true]);
        }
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
        }), None, false).unwrap();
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
        assert_eq!([rate((1920, 1080)), rate((2560, 1440)), rate((3840, 2160))], [30, 20, 10]);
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
