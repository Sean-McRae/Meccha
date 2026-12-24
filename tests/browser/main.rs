//! The browser suites, each a module of one test binary: they run beside
//! each other, and an edit links one binary instead of seven. One suite
//! alone: `cargo test --test browser browser_input::`.

mod browser_core;
mod browser_dom;
mod browser_actions;
mod browser_input;
mod browser_capture;
mod browser_stream;
mod browser_net;
mod chrome_slot;

/// The Chrome to test with, once a slot for one is free.
fn chrome() -> Option<std::path::PathBuf> {
    chrome_slot::chrome(meccha::browser::find_chrome(None))
}
