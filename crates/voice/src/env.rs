//! The environment the person started Meccha with.
//!
//! A project's settings can set variables of this process, and voice must
//! not follow them: they could move the sound server, the model folder or
//! the transcription server. So voice reads variables only from here.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

static START: OnceLock<HashMap<String, String>> = OnceLock::new();

/// Call first in `main`, before any settings are read.
pub fn remember() {
    var("");
}

pub fn var(name: &str) -> Option<String> {
    let start = START.get_or_init(|| {
        std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect()
    });
    start.get(name).filter(|v| !v.trim().is_empty()).cloned()
}

fn home() -> PathBuf {
    var("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from)
}

fn folder(xdg: &str, linux: &str) -> PathBuf {
    if cfg!(target_os = "macos") {
        return home().join("Library/Application Support/meccha");
    }
    var(xdg).map_or_else(|| home().join(linux), PathBuf::from).join("meccha")
}

/// The person's own config file, the same as `config::config_file`.
pub fn config_file() -> PathBuf {
    var("MECCHA_CONFIG_DIR").map_or_else(|| folder("XDG_CONFIG_HOME", ".config"), PathBuf::from).join("config.json")
}

/// Where models are kept.
pub fn model_folder() -> PathBuf {
    folder("XDG_DATA_HOME", ".local/share").join("voice")
}
