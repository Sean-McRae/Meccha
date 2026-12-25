//! One timer for everything that moves.

use std::sync::{Condvar, Mutex};
use std::time::Instant;

/// Calls `tick` when a frame is due. `tick` answers when the next one is;
/// `None` lets the clock sleep until [`Clock::wake`]. A frame that comes
/// late is drawn once, for the time it is then: missed ones are not made up.
pub struct Clock {
    tick: fn(Instant) -> Option<Instant>,
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    due: Option<Instant>,
    running: bool,
}

impl Clock {
    pub const fn new(tick: fn(Instant) -> Option<Instant>) -> Self {
        Self { tick, state: Mutex::new(State { due: None, running: false }), changed: Condvar::new() }
    }

    /// A frame is wanted at `at`, or sooner if one already is.
    pub fn wake(&'static self, at: Instant) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.due.is_some_and(|due| due <= at) {
            return;
        }
        state.due = Some(at);
        if state.running {
            self.changed.notify_one();
        } else {
            state.running = true;
            let started = std::thread::Builder::new().name("clock".into()).spawn(move || self.run());
            state.running = started.is_ok();
        }
    }

    fn run(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            let now = Instant::now();
            state = match state.due {
                None => self.changed.wait(state).unwrap_or_else(|p| p.into_inner()),
                Some(due) if due > now => self.changed.wait_timeout(state, due - now).unwrap_or_else(|p| p.into_inner()).0,
                Some(_) => {
                    state.due = None;
                    drop(state);
                    let next = (self.tick)(now);
                    let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    state.due = match (state.due, next) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                    state
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn it_ticks_while_something_moves_and_then_sleeps() {
        static TICKS: AtomicUsize = AtomicUsize::new(0);
        static CLOCK: Clock = Clock::new(|now| (TICKS.fetch_add(1, Ordering::SeqCst) % 3 < 2).then_some(now + Duration::from_millis(5)));
        for round in 1..=2 {
            CLOCK.wake(Instant::now());
            let end = Instant::now() + Duration::from_secs(5);
            while TICKS.load(Ordering::SeqCst) < 3 * round && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(2));
            }
            std::thread::sleep(Duration::from_millis(40));
            assert_eq!(TICKS.load(Ordering::SeqCst), 3 * round);
        }
    }
}
