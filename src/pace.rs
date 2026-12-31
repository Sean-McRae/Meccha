//! Where the time goes. With `MECCHA_PACE=FILE` every step on the way from
//! the start of the program to a request, and from an answer to the next, is
//! written there as `<milliseconds since 1970>\t<step>`; `scripts/pace.mjs`
//! reads it. Without it a mark costs one look at the clock and at a flag.

use std::io::Write as _;
use std::sync::{Mutex, OnceLock};

static TO: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();

/// `what` is done now.
pub fn mark(what: &str) {
    mark_at(what, std::time::Instant::now());
}

/// `what` was done at `then`.
pub fn mark_at(what: &str, then: std::time::Instant) {
    let to = TO.get_or_init(|| {
        let path = std::env::var_os("MECCHA_PACE")?;
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok().map(Mutex::new)
    });
    if let Some(file) = to {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().saturating_sub(then.elapsed()).as_secs_f64() * 1000.0;
        // One write, so that two steps never share a line.
        let _ = file.lock().unwrap_or_else(|p| p.into_inner()).write_all(format!("{at:.3}\t{what}\n").as_bytes());
    }
}
