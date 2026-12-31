//! A keyboard for a program whose output goes elsewhere. The program reads
//! from it as from a terminal, so it asks as it would ask there, and what it
//! prints still comes through its pipes, clean and in two streams.

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::*;

/// Whether what is typed into a program can be seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Echo {
    On,
    /// A line is read and not shown: a password.
    Off,
    /// The program reads key by key and shows what it likes, or nobody can
    /// tell.
    Unsure,
}

/// How things stand at the keyboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    pub echo: Echo,
    /// The line the program wrote to the terminal itself and stopped in.
    pub row: String,
    /// Another number when anything was written there since.
    pub at: u64,
}
