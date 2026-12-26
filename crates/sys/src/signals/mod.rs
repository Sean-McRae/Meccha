//! What ends this program from outside (a signal, Ctrl+C, a closed window)
//! and changes of the terminal's size, handed to ordinary functions on a
//! thread of their own.

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::{end_for, watch_exit, watch_size};

use std::sync::atomic::{AtomicBool, Ordering};

/// The number of "the reader of the output left".
pub const SIGPIPE: i32 = 13;

static EXITING: AtomicBool = AtomicBool::new(false);

/// An exit was asked for, and the function given to [`watch_exit`] runs.
pub fn exiting() -> bool {
    EXITING.load(Ordering::SeqCst)
}
