//! What the computer plays, in a film of it.
//!
//! It is kept beside the film as it comes, on a thread of its own, and each
//! piece of it is put where its pictures are when the film is over: until then
//! only the times are noted. Where the film waits, it is silent; while
//! something sounds, nothing is left out.
//!
//! Where it comes from is not known here. `crates/ears` gives it, and that
//! cannot open a microphone.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Samples of each of two sides in a second.
pub const HEARD: u32 = 48_000;
/// What is louder than this is a sound.
const LOUD: f32 = 0.003;
/// How long the system may take to open its sound before the film begins
/// without it. One that asks the person first may take longer, and is in the
/// film from their yes on.
const OPENS: Duration = Duration::from_secs(4);
/// A pause this long still belongs to what is heard.
const PAUSE: f64 = 0.5;
/// After a standstill what is heard begins so much earlier: that something
/// sounds is known a moment after it began.
const LEAD: f64 = 0.5;
/// Under a voice it is so loud, and that is reached in so many seconds.
const UNDER: f64 = 0.25;
const SINKS: f64 = 0.3;
/// Samples in a hundredth of a second: where a piece begins or ends it fades
/// over that, or it would click.
const STEP: u64 = HEARD as u64 / 100;

/// What is played, as one steady stream of two sides, a sample of each in
/// turn, at [`HEARD`]; where nothing plays it gives silence.
pub trait Hears {
    /// Waits a moment and gives what came since. An error is the end.
    fn next(&mut self) -> Result<Vec<f32>, String>;

    /// Why silence may be none, where the system gives reason to think so.
    fn doubt(&mut self) -> Option<String> {
        None
    }
}

/// Opens it, on the thread that will ask it.
pub type OpensSound = Box<dyn FnOnce() -> Result<Box<dyn Hears>, String> + Send>;

/// What of the computer's sound is in a finished film.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sound {
    /// So many seconds of it are to be heard.
    pub seconds: f64,
    /// Why there is none or not all of it.
    pub why: Option<String>,
}

#[derive(Default)]
struct Kept {
    /// When the first sample was played.
    began: Option<Instant>,
    frames: u64,
    /// When something was heard last.
    loud: Option<Instant>,
    why: Option<String>,
    doubt: Option<String>,
}

/// A piece of the film and what was to be heard then.
#[derive(Clone, Copy)]
struct Piece {
    /// Seconds of the film.
    at: f64,
    from: Instant,
    seconds: f64,
    /// A standstill was left out before it, and that was silent.
    rested: bool,
}

pub(super) struct Hearing {
    raw: PathBuf,
    kept: Arc<Mutex<Kept>>,
    over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pieces: Vec<Piece>,
}

fn seconds(s: f64) -> Duration {
    Duration::from_secs_f64(s.max(0.0))
}

fn frames(s: f64) -> u64 {
    (s.max(0.0) * f64::from(HEARD)).round() as u64
}

fn lock(kept: &Mutex<Kept>) -> MutexGuard<'_, Kept> {
    kept.lock().unwrap_or_else(|p| p.into_inner())
}

fn hears(opens: OpensSound, raw: &Path, kept: &Mutex<Kept>, over: &AtomicBool) -> Result<(), String> {
    let failed = |e: io::Error| format!("it could not be kept: {e}");
    let mut ears = opens()?;
    if over.load(Ordering::SeqCst) {
        return Ok(());
    }
    let mut to = BufWriter::new(File::create(raw).map_err(failed)?);
    let (mut began, mut given) = (Instant::now(), 0);
    lock(kept).began = Some(began);
    while !over.load(Ordering::SeqCst) {
        let sound = ears.next()?;
        for sample in &sound {
            to.write_all(&((sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes()).map_err(failed)?;
        }
        let last = sound.chunks_exact(2).rposition(|both| both.iter().any(|s| s.abs() > LOUD)).map(|n| given + n as u64);
        given += sound.len() as u64 / 2;
        let at = |frame: u64| seconds(frame as f64 / f64::from(HEARD));
        // It is heard after it was played, now sooner and now later: the
        // soonest is nearest to when it was.
        began = Instant::now().checked_sub(at(given)).map_or(began, |soonest| began.min(soonest));
        let mut kept = lock(kept);
        (kept.began, kept.frames) = (Some(began), given);
        kept.loud = last.map(|last| began + at(last)).or(kept.loud);
        kept.doubt = ears.doubt().or(kept.doubt.take());
    }
    to.flush().map_err(failed)
}

impl Hearing {
    /// Begins to hear; gives up waiting after a moment, not hearing. `raw`:
    /// where it is kept meanwhile.
    pub(super) fn begin(raw: PathBuf, opens: OpensSound) -> Hearing {
        let (kept, over) = (Arc::<Mutex<Kept>>::default(), Arc::<AtomicBool>::default());
        let (to, all, ends) = (raw.clone(), kept.clone(), over.clone());
        let thread = std::thread::Builder::new().name("record-hears".into()).spawn(move || {
            if let Err(why) = hears(opens, &to, &all, &ends) {
                lock(&all).why = Some(why);
            }
        });
        let thread = thread.map_err(|e| lock(&kept).why = Some(e.to_string())).ok();
        let until = Instant::now() + OPENS;
        let waits = || { let kept = lock(&kept); kept.began.is_none() && kept.why.is_none() };
        while waits() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        Hearing { raw, kept, over, thread, pieces: Vec::new() }
    }

    /// Why nothing can be heard so far.
    pub(super) fn silent(&self) -> Option<String> {
        let kept = lock(&self.kept);
        match (&kept.why, kept.began) {
            (Some(why), _) => Some(why.clone()),
            (None, None) => Some("the system has not opened its sound yet, and may be asking the person".into()),
            _ => None,
        }
    }

    /// Whether something was to be heard in the last `passed` seconds before
    /// `until`, or a moment earlier.
    pub(super) fn sounds(&self, until: Instant, passed: f64) -> bool {
        lock(&self.kept).loud.is_some_and(|loud| until.saturating_duration_since(loud).as_secs_f64() <= passed + PAUSE)
    }

    /// The film goes on at `at` with what was from `from` on.
    pub(super) fn goes_on(&mut self, at: f64, from: Instant, passed: f64, rested: bool) {
        if let Some(last) = self.pieces.last_mut().filter(|_| !rested) {
            let apart = from.saturating_duration_since(last.from).as_secs_f64() - last.seconds;
            if (last.at + last.seconds - at).abs() < 1e-3 && apart.abs() < 1e-3 {
                last.seconds += passed;
                return;
            }
        }
        self.pieces.push(Piece { at, from, seconds: passed, rested });
    }

    /// No more is heard. What was played last may be on its way still.
    fn ends(&mut self) {
        const ON_ITS_WAY: Duration = Duration::from_millis(600);
        if let Some(last) = self.pieces.last() {
            let (needs, until) = (last.from + seconds(last.seconds), Instant::now() + ON_ITS_WAY);
            let has = || { let kept = lock(&self.kept); kept.why.is_some() || kept.began.is_none_or(|began| began + seconds(kept.frames as f64 / f64::from(HEARD)) >= needs) };
            while !has() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.over.store(true, Ordering::SeqCst);
        // One that waits for the person's answer is left alone: it ends by
        // itself when it hears that it is over.
        if lock(&self.kept).began.is_some() {
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// Writes what belongs to a film of `long` seconds as a WAV. `spoken`:
    /// from when to when somebody speaks over it.
    pub(super) fn writes(&mut self, to: &Path, long: f64, spoken: &[(f64, f64)]) -> io::Result<Sound> {
        self.ends();
        let (began, why) = { let kept = lock(&self.kept); (kept.began, kept.why.clone().or(kept.doubt.clone())) };
        let Some(began) = began.filter(|_| self.raw.exists()) else { return Ok(Sound { seconds: 0.0, why: self.silent() }) };
        let whole = frames(long);
        // Where it goes, where it is, and how long.
        let mut pieces: Vec<(u64, u64, u64)> = Vec::new();
        let mut last: Option<Piece> = None;
        for piece in &self.pieces {
            let (mut at, mut long) = (frames(piece.at), frames(piece.seconds));
            let late = began.saturating_duration_since(piece.from).as_secs_f64();
            let mut from = frames(piece.from.saturating_duration_since(began).as_secs_f64());
            (at, long) = (at + frames(late), long.saturating_sub(frames(late)));
            if let Some(before) = last.filter(|_| piece.rested) {
                let free = piece.from.saturating_duration_since(before.from + seconds(before.seconds)).as_secs_f64();
                let lead = frames(free.min(LEAD)).min(at).min(from);
                (at, from, long) = (at - lead, from - lead, long + lead);
            }
            if let Some(before) = pieces.last_mut() {
                before.2 = before.2.min(at.saturating_sub(before.0));
            }
            pieces.push((at, from, long.min(whole.saturating_sub(at))));
            last = Some(*piece);
        }
        let mut raw = BufReader::new(File::open(&self.raw)?);
        let mut to = BufWriter::new(File::create(to)?);
        header(&mut to, whole)?;
        let loud_at = |frame: u64| {
            let at = frame as f64 / f64::from(HEARD);
            let apart = spoken.iter().map(|(from, until)| (from - at).max(at - until).max(0.0)).fold(f64::INFINITY, f64::min);
            UNDER + (1.0 - UNDER) * (apart / SINKS).min(1.0)
        };
        let (mut at, mut sounds) = (0, 0);
        for (place, from, long) in pieces {
            silence(&mut to, place.saturating_sub(at))?;
            at = at.max(place);
            raw.seek(SeekFrom::Start(from * 4))?;
            let mut done = 0;
            while done < long {
                let count = STEP.min(long - done);
                let mut bytes = vec![0; count as usize * 4];
                // Where it ended early there is silence.
                let mut had = 0;
                while had < bytes.len() {
                    match raw.read(&mut bytes[had..])? {
                        0 => break,
                        more => had += more,
                    }
                }
                let (first, then) = (loud_at(at), loud_at(at + count));
                let mut loud = false;
                for (n, both) in bytes.chunks_exact_mut(4).enumerate() {
                    let n = n as u64;
                    let edge = (done + n + 1).min(long - done - n).min(STEP) as f64 / STEP as f64;
                    let gain = edge * (first + (then - first) * n as f64 / count as f64);
                    for one in both.chunks_exact_mut(2) {
                        let sample = (f64::from(i16::from_le_bytes([one[0], one[1]])) * gain) as i16;
                        loud |= f32::from(sample).abs() > LOUD * f32::from(i16::MAX);
                        one.copy_from_slice(&sample.to_le_bytes());
                    }
                }
                to.write_all(&bytes)?;
                sounds += if loud { count } else { 0 };
                (at, done) = (at + count, done + count);
            }
        }
        silence(&mut to, whole.saturating_sub(at))?;
        to.flush()?;
        Ok(Sound { seconds: sounds as f64 / f64::from(HEARD), why })
    }
}

impl Drop for Hearing {
    fn drop(&mut self) {
        self.pieces.clear();
        self.ends();
        let _ = std::fs::remove_file(&self.raw);
    }
}

fn header(to: &mut impl Write, frames: u64) -> io::Result<()> {
    let bytes = u32::try_from(frames * 4).unwrap_or(u32::MAX - 36);
    to.write_all(b"RIFF")?;
    to.write_all(&(bytes + 36).to_le_bytes())?;
    to.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0")?;
    to.write_all(&HEARD.to_le_bytes())?;
    to.write_all(&(HEARD * 4).to_le_bytes())?;
    to.write_all(b"\x04\0\x10\0data")?;
    to.write_all(&bytes.to_le_bytes())
}

fn silence(to: &mut impl Write, frames: u64) -> io::Result<()> {
    io::copy(&mut io::repeat(0).take(frames * 4), to).map(drop)
}
