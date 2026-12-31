//! Asking the system for something that may never answer.

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How many questions of one kind are still without an answer. While there is
/// one, no further is asked: it would only wait too.
pub(crate) struct Patience(AtomicUsize);

impl Patience {
    pub(crate) const fn new() -> Patience {
        Patience(AtomicUsize::new(0))
    }

    /// Whether one is still without an answer.
    pub(crate) fn hangs(&self) -> bool {
        self.0.load(Ordering::SeqCst) > 0
    }

    /// What `ask` gives, waiting no longer than `most`. None: it takes longer,
    /// or an earlier one still does.
    pub(crate) fn wait<T: Send + 'static>(&'static self, most: Duration, ask: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        if self.hangs() {
            return None;
        }
        // Set by whichever of the two is done with it first.
        let over = Arc::new(AtomicBool::new(false));
        let (theirs, (tell, told)) = (over.clone(), channel());
        std::thread::spawn(move || {
            let _ = tell.send(ask());
            if theirs.swap(true, Ordering::SeqCst) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        });
        match told.recv_timeout(most) {
            Ok(answer) => Some(answer),
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => {
                self.0.fetch_add(1, Ordering::SeqCst);
                if over.swap(true, Ordering::SeqCst) {
                    // It came in this very moment.
                    self.0.fetch_sub(1, Ordering::SeqCst);
                    return told.try_recv().ok();
                }
                None
            }
        }
    }
}

/// Run a program to its end, and end it when that takes longer than `most`.
/// Whether it did what it was to do.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn runs(cmd: &mut Command, most: Duration) -> bool {
    let Ok(mut child) = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    let began = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if began.elapsed() < most => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_hangs_is_waited_for_once() {
        static ASKED: Patience = Patience::new();
        assert_eq!(ASKED.wait(Duration::from_secs(5), || 7), Some(7));
        let began = Instant::now();
        assert_eq!(ASKED.wait(Duration::from_millis(50), || std::thread::sleep(Duration::from_millis(1_500))), None);
        // Nobody waits again while it hangs.
        assert_eq!(ASKED.wait(Duration::from_secs(5), || 7), None);
        assert!(began.elapsed() < Duration::from_millis(1_200), "{:?}", began.elapsed());
        // Once it has come back all is as before.
        while ASKED.hangs() {
            assert!(began.elapsed() < Duration::from_secs(20), "it never came back");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(ASKED.wait(Duration::from_secs(5), || 8), Some(8));
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_hangs_is_ended() {
        let began = Instant::now();
        assert!(!runs(Command::new("sleep").arg("30"), Duration::from_millis(100)));
        assert!(began.elapsed() < Duration::from_secs(10));
        assert!(runs(&mut Command::new("true"), Duration::from_secs(10)));
        assert!(!runs(&mut Command::new("no-such-program-here"), Duration::from_secs(10)));
    }
}
