//! What the machine has.

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::memory;

/// What this process and those it starts may use of it: less than there is in
/// a container, for example. A server beside it has its own part.
#[cfg(unix)]
pub use imp::own_memory;
#[cfg(windows)]
pub use imp::memory as own_memory;

/// Main memory in bytes.
#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub total: u64,
    pub free: u64,
}
