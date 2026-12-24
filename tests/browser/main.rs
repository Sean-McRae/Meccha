//! The browser suites, each a module of one test binary: they run beside
//! each other, and an edit links one binary instead of seven. One suite
//! alone: `cargo test --test browser browser_wp3::`.

mod browser_core;
mod browser_wp1;
mod browser_wp2;
mod browser_wp3;
mod browser_wp4;
mod browser_wp5;
mod browser_wp6;

/// At most this many Chromes at once in the suites that ask: their tests
/// mostly wait on one, and the machine running them is shared.
static CHROMES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
