//! Which call into the sound system takes long, or never comes back. With
//! `MECCHA_EARS_STEPS` set to a file, a line is written there before each
//! call and one after it, so the last line names the one that hangs.

use std::io::Write;
use std::time::Instant;

/// Makes one call into the system.
pub fn step<T>(name: &str, call: impl FnOnce() -> T) -> T {
    let Some(path) = std::env::var_os("MECCHA_EARS_STEPS") else { return call() };
    let write = |what: String| {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = file.write_all(format!("{at} {} {name}: {what}\n", std::process::id()).as_bytes());
        }
    };
    write("asked".into());
    let began = Instant::now();
    let out = call();
    write(format!("answered after {} ms", began.elapsed().as_millis()));
    out
}
