//! Stealth-delay accounting (Part D §1, Part A §3).
//!
//! WindMouse's per-tick sleeps and the deliberate holds of `mouse_hold`,
//! `key_hold` and `key_press` are human-mimicry time, not daemon overhead,
//! so the latency log (WP7 `control::signals`) records them separately.
//! Pyris carries the accumulator in a contextvar and mutates the *object*
//! in place so the parent task sees what the dispatched task added; here the
//! accumulator is a shared handle carried by a task-local:
//!
//! ```ignore
//! let acc = reset_stealth_timer();            // before dispatching
//! let out = acc.scope(dispatch(...)).await;   // actions report into it
//! log_latency(route, name, total_ms, acc.seconds() * 1000.0);
//! ```
//!
//! [`report_stealth_delay`] outside any scope is a silent no-op (actions run
//! directly in a test). A dispatcher that moves work onto a new task must
//! wrap it with [`propagate`] so the spawned future keeps the accumulator.
//!
//! What is reported (must match Pyris, the latency log depends on it):
//! `_move_to` and curved `mouse_drag` tick sleeps, `_space_from_last_release`
//! waits, the `key_press` hold (if non-zero), `mouse_hold`'s *measured* held
//! time and `key_hold`'s *requested* hold. Not reported: `type_paced`'s
//! per-character sleeps, `drag_native`'s 30 ms sleeps, polling in
//! `wait_for_visual_change`, the dialog handler's 0.5 s bound.

use std::future::Future;
use std::sync::{Arc, Mutex};

tokio::task_local! {
    static ACCUMULATOR: StealthAccumulator;
}

/// pyris: `_StealthAccumulator`: seconds of intentional delay in one request.
#[derive(Debug, Clone, Default)]
pub struct StealthAccumulator(Arc<Mutex<f64>>);

impl StealthAccumulator {
    /// Seconds reported so far.
    pub fn seconds(&self) -> f64 {
        *self.0.lock().unwrap()
    }

    fn add(&self, s: f64) {
        *self.0.lock().unwrap() += s;
    }

    /// Run `fut` with this accumulator active (the contextvar `set`).
    pub async fn scope<F: Future>(&self, fut: F) -> F::Output {
        ACCUMULATOR.scope(self.clone(), fut).await
    }
}

/// pyris: `reset_stealth_timer()`: a fresh accumulator for one request.
/// Activate it around the dispatch with [`StealthAccumulator::scope`] and
/// read the *returned* handle afterwards.
pub fn reset_stealth_timer() -> StealthAccumulator {
    StealthAccumulator::default()
}

/// pyris: `_report_stealth_delay(seconds)`: add to the active accumulator,
/// if any. Never fails.
pub fn report_stealth_delay(seconds: f64) {
    let _ = ACCUMULATOR.try_with(|acc| acc.add(seconds));
}

/// The accumulator active on this task, if any.
pub fn current() -> Option<StealthAccumulator> {
    ACCUMULATOR.try_with(|acc| acc.clone()).ok()
}

/// Carry the current accumulator (if any) into `fut`, for a dispatcher that
/// runs the action on a spawned task (`tokio::spawn(propagate(fut))`).
pub fn propagate<F: Future>(fut: F) -> impl Future<Output = F::Output> {
    let acc = current();
    async move {
        match acc {
            Some(acc) => acc.scope(fut).await,
            None => fut.await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn accumulates_inside_scope_only() {
        report_stealth_delay(1.0); // no scope: ignored, no panic
        let acc = reset_stealth_timer();
        acc.scope(async {
            report_stealth_delay(0.25);
            // A spawned task keeps it only through `propagate`.
            tokio::spawn(propagate(async { report_stealth_delay(0.5) }))
                .await
                .unwrap();
            tokio::spawn(async { report_stealth_delay(10.0) }).await.unwrap();
        })
        .await;
        assert!((acc.seconds() - 0.75).abs() < 1e-12, "{}", acc.seconds());
        assert!(current().is_none());
    }
}
