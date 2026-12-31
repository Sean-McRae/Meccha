//! What the browser takes from the program that embeds it: the user's
//! directories and browser settings, and who to tell about a recording.
//! Meccha uses the same `home_dir` and `config_dir`.

use serde_json::Value;
use std::path::PathBuf;
use std::sync::OnceLock;

pub fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// `MECCHA_CONFIG_DIR`, else `meccha` in the user's configuration directory.
pub fn config_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("MECCHA_CONFIG_DIR") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    dirs::config_dir().unwrap_or_else(|| home_dir().join(".config")).join("meccha")
}

/// The `browser` object of the user's `config.json`.
pub(crate) fn settings() -> Option<Value> {
    let text = std::fs::read_to_string(config_dir().join("config.json")).ok()?;
    let mut config: Value = serde_json::from_str(&text).ok()?;
    config.get_mut("browser").map(Value::take).filter(|b| !b.is_null())
}

static ON_CAPTURE: OnceLock<fn(&Value)> = OnceLock::new();

/// Call `f` with every network recording (HAR) before it is written, so the
/// program can register the credentials in it as secrets.
pub fn on_capture(f: fn(&Value)) {
    let _ = ON_CAPTURE.set(f);
}

static CURSOR_TRAVELS: OnceLock<fn() -> bool> = OnceLock::new();

/// Ask `f` whether the cursor may glide and pulse. Where it may not, it is
/// just where the agent is; no action waits for it.
pub fn cursor_travels(f: fn() -> bool) {
    let _ = CURSOR_TRAVELS.set(f);
}

pub(crate) fn still_cursor() -> bool {
    CURSOR_TRAVELS.get().is_some_and(|travels| !travels())
}

static CALLED: OnceLock<fn(&str) -> String> = OnceLock::new();

/// Ask `f` what the agent with a client id is called.
pub fn agents_are_called(f: fn(&str) -> String) {
    let _ = CALLED.set(f);
}

pub(crate) fn called(client: &str) -> String {
    CALLED.get().map_or_else(|| client.to_string(), |f| f(client))
}

pub(crate) fn captured(har: &Value) {
    if let Some(f) = ON_CAPTURE.get() {
        f(har);
    }
}
