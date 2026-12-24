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
mod chrome_slot;

/// The Chrome to test with, once a slot for one is free.
fn chrome() -> Option<std::path::PathBuf> {
    chrome_slot::chrome(meccha::browser::find_chrome(None))
}
