//! What Meccha asks of the operating system, with one implementation per
//! platform behind the same functions: files private to the user, locks,
//! processes and everything they start, the terminal, clocks, and the local
//! channel to the daemon. The rest of Meccha calls these and stays free of
//! platform conditions.

pub mod clock;
pub mod fs;
pub mod ipc;
pub mod keyboard;
pub mod machine;
pub mod path;
pub mod proc;
pub mod shell;
pub mod signals;
pub mod term;
#[cfg(windows)]
pub mod win;
