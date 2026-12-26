//! Files private to this user, locks between processes, links, free space.

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::*;

/// Which file a name leads to: two names of one file have the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Identity {
    pub device: u64,
    pub file: u64,
}

use std::path::Path;

/// Make `path` readable by this user only: `0700` for directories and `0600`
/// for files, or on Windows an access list of this user, the system and
/// administrators. Errors are ignored (the caller's write already happened).
pub fn make_private(path: &Path) {
    let _ = try_make_private(path);
}
