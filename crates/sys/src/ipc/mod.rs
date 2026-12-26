//! The local channel between a daemon and its clients, named by a path in a
//! folder only this user can enter. On Unix that path is a socket. On
//! Windows it is a small file that names a pipe, whose access list lets only
//! this user in.

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::*;

/// Who is on the other end of a connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caller {
    /// Its user's number, on systems that have one.
    pub uid: Option<u32>,
    /// The process, when the system tells.
    pub pid: Option<i32>,
    /// It runs as the same user as this process. An unknown caller does not.
    pub same_user: bool,
}
