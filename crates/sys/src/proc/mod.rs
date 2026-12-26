//! Processes: starting a command so that it can be stopped together with
//! everything it starts, telling one process from another, and asking a
//! program to stop.
//!
//! A command's `group` is the id of its first process. On Unix that is its
//! process group; on Windows it names the job object the command runs in.

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::*;

use std::io;

/// Commands that can be started in a group of their own.
pub trait SpawnGroup {
    type Child;
    /// Start it in its own group, which ends with Meccha at the latest.
    fn spawn_group(&mut self) -> io::Result<Self::Child>;
    /// Start it in its own group, free to outlive this process.
    fn spawn_detached(&mut self) -> io::Result<Self::Child>;
}

/// Stop a group and what escaped it, at once and without asking.
pub fn kill_group(group: i32) {
    trees(&[group]).iter().for_each(Tree::kill);
}
