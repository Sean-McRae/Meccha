//! The terminal this program runs in: the modes of its keyboard, the bytes
//! typed, and its size. Both platforms deliver keys as the byte sequences
//! terminals have always sent, so what decodes them is shared.

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::*;

/// What waiting for the keyboard came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    /// Something can be read.
    Yes,
    /// Nothing came in time.
    No,
    /// The terminal is gone.
    Closed,
}

/// The standard streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    In,
    Out,
    Err,
}
