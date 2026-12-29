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

#[cfg(not(windows))]
fn home() -> PathBuf {
    var("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from)
}

#[cfg(windows)]
fn home() -> PathBuf {
    var("USERPROFILE")
        .or_else(|| var("HOME"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
}

#[cfg(not(windows))]
fn folder(xdg: &str, linux: &str) -> PathBuf {
    if cfg!(target_os = "macos") {
        return home().join("Library/Application Support/meccha");
    }
    var(xdg).map_or_else(|| home().join(linux), PathBuf::from).join("meccha")
}

/// Windows: `%APPDATA%\meccha`, the same directory `dirs::config_dir` gives
/// Meccha's own config file (`%APPDATA%\meccha\config.json`).
#[cfg(windows)]
fn config_folder() -> PathBuf {
    var("MECCHA_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| var("APPDATA").map(|d| PathBuf::from(d).join("meccha")))
        .unwrap_or_else(|| home().join("AppData").join("Roaming").join("meccha"))
}

/// Windows keeps the large model files under `%LOCALAPPDATA%\meccha\voice`.
#[cfg(windows)]
fn data_folder() -> PathBuf {
    var("LOCALAPPDATA")
        .or_else(|| var("APPDATA"))
        .map(|d| PathBuf::from(d).join("meccha"))
        .unwrap_or_else(|| home().join("AppData").join("Local").join("meccha"))
}

/// The person's own config file, the same as `config::config_file`.
pub fn config_file() -> PathBuf {
    #[cfg(windows)]
    {
        config_folder().join("config.json")
    }
    #[cfg(not(windows))]
    {
        if let Some(dir) = var("MECCHA_CONFIG_DIR") {
            return PathBuf::from(dir).join("config.json");
        }
        folder("XDG_CONFIG_HOME", ".config").join("config.json")
    }
}

/// Where models are kept.
pub fn model_folder() -> PathBuf {
    #[cfg(windows)]
    {
        data_folder().join("voice")
    }
    #[cfg(not(windows))]
    {
        folder("XDG_DATA_HOME", ".local/share").join("voice")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_have_a_config_file_and_a_voice_folder() {
        assert!(config_file().ends_with("config.json"));
        assert!(model_folder().ends_with("voice"));
    }
}
