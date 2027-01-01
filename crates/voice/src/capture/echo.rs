//! Whether this computer plays something else than Meccha's own voice while
//! the microphone is open: a film, a call. While it does, nothing the
//! microphone hears counts ([`crate::talk::own_voice`]). Nothing of it is
//! kept, and it leaves the machine as little as the microphone's sound does.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::features::RATE;
use crate::talk::own_voice::ECHO;
use crate::Beside;

/// Opens what this computer plays, on the thread that then reads it: mono at
/// [`RATE`], in step with the clock, silence included.
pub type Played = fn() -> Result<Box<dyn FnMut() -> Result<Vec<f32>, String>>, String>;

/// Nothing was told of what is played for so long: it may be anything.
const UNTOLD: Duration = Duration::from_millis(500);

/// A hundredth of a second.
const PART: usize = RATE / 100;
/// Quieter than this is nothing that could be heard as a word.
const SILENT: f32 = 0.0003;

#[derive(Default)]
struct Shared {
    /// When something was told of it last, and when that could be heard.
    told: Mutex<Option<Instant>>,
    loud: Mutex<Option<Instant>>,
    /// Why nothing is known of what is played.
    unknown: Mutex<Option<String>>,
    /// What is played is known by now.
    known: AtomicBool,
    over: AtomicBool,
}

/// Whether any part of it could be heard.
fn is_loud(sound: &[f32]) -> bool {
    sound.chunks(PART).any(|part| part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32 > SILENT * SILENT)
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|p| p.into_inner())
}

/// Listens to what is played, on a thread of its own, for as long as it
/// lasts.
pub struct Echo(Arc<Shared>);

impl Echo {
    pub fn new(open: Played) -> Echo {
        let shared = Arc::new(Shared::default());
        let to = shared.clone();
        crate::spawn("voice-played", move || {
            let read = || -> Result<(), String> {
                let mut read = open()?;
                while !to.over.load(Ordering::SeqCst) {
                    let sound = read()?;
                    let now = Instant::now();
                    *lock(&to.told) = Some(now);
                    if is_loud(&sound) {
                        *lock(&to.loud) = Some(now);
                    }
                    to.known.store(true, Ordering::SeqCst);
                }
                Ok(())
            };
            if let Err(why) = read() {
                to.known.store(false, Ordering::SeqCst);
                *lock(&to.unknown) = Some(why);
            }
        });
        Echo(shared)
    }

    /// Whether something is played, or was until a moment ago: it may still
    /// be in the room.
    pub fn beside(&self) -> Beside {
        let since = |of: &Mutex<Option<Instant>>, most: Duration| lock(of).is_some_and(|at| at.elapsed() < most);
        match self.0.known.load(Ordering::SeqCst) {
            false => Beside::Unknown,
            true if since(&self.0.told, UNTOLD) && !since(&self.0.loud, ECHO) => Beside::Silent,
            true => Beside::Sounds,
        }
    }

    /// Whether anything was heard of what is played since then. A system may
    /// give silence instead of saying that it does not let Meccha hear.
    pub fn heard_since(&self, then: Instant) -> bool {
        lock(&self.0.loud).is_some_and(|loud| loud >= then)
    }

    /// Told once: why what is played stays in.
    pub fn unknown(&self) -> Option<String> {
        lock(&self.0.unknown).take()
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        self.0.over.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A film of half a second, silence, and then nothing is told any more.
    #[test]
    fn what_is_played_is_known_while_it_can_be_heard() {
        let echo = Echo::new(|| {
            let mut piece = 0;
            Ok(Box::new(move || {
                piece += 1;
                std::thread::sleep(Duration::from_millis(if piece > 250 { 5_000 } else { 10 }));
                Ok(vec![if (50..100).contains(&piece) { 0.1 } else { 0.0001 }; PART])
            }))
        });
        let mut seen = vec![echo.beside()];
        let until = Instant::now() + Duration::from_secs(20);
        while seen.len() < 5 && Instant::now() < until {
            let now = echo.beside();
            if seen.last() != Some(&now) {
                seen.push(now);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(seen, [Beside::Unknown, Beside::Silent, Beside::Sounds, Beside::Silent, Beside::Sounds]);
    }

    #[test]
    fn why_it_is_not_known_is_told_once() {
        let echo = Echo::new(|| Err("no permission".into()));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < until {
            if let Some(why) = echo.unknown() {
                assert_eq!(why, "no permission");
                return assert_eq!(echo.unknown(), None);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("never told");
    }
}
