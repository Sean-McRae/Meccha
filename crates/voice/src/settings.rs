//! The person's voice settings: the `voice` object of their own config
//! file. A project's settings are never read here, so a repository cannot
//! choose the microphone, the server or anything else about voice.
//!
//! The engine only reads them. The interface keeps settings of its own in
//! the same object and is the one that writes it.
//!
//! ```json
//! "voice": {
//!   "microphone": "alsa_input.usb-…",
//!   "language": "de",
//!   "fillers": false,
//!   "speaks_as": "Everly",
//!   "speed": 1.2,
//!   "vocabulary": ["Meccha", "Kubernetes"],
//!   "server": { "url": "http://localhost:8000/v1", "model": "whisper-1", "key_env": "MY_KEY", "live": true }
//! }
//! ```

use std::path::Path;

use serde::Deserialize;

use super::env;
use super::error::{ErrorKind, VoiceError};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// A `Microphone::id`; `None` is the system's default.
    pub microphone: Option<String>,
    /// The language spoken; `None` detects it.
    pub language: Option<String>,
    /// Write "um" and repeated words as spoken (the default).
    pub fillers: Option<bool>,
    /// Names and terms the person always wants recognized.
    pub vocabulary: Vec<String>,
    /// Who speaks: a name of [`super::talk::natural::VOICES`], or [`SYSTEM`]
    /// for this computer's own voice.
    pub speaks_as: Option<String>,
    /// How fast, 1 as the voice does by itself.
    pub speed: Option<f32>,
    /// Transcribe on this server instead of on this machine.
    pub server: Option<Server>,
}

/// This computer's own voice, as [`Settings::speaks_as`].
pub const SYSTEM: &str = "system";
/// Slower or faster than this nobody understands it.
pub const SPEEDS: std::ops::RangeInclusive<f32> = 0.5..=3.0;

/// A server with OpenAI's transcription interface.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Server {
    /// The base address, up to `/v1`.
    pub url: String,
    pub model: String,
    /// The variable that holds the key.
    pub key_env: Option<String>,
    /// Send sound while the person is still speaking, for live text. The
    /// same words are then sent several times.
    pub live: bool,
}

fn wrong(path: &Path, why: impl std::fmt::Display) -> VoiceError {
    VoiceError::new(ErrorKind::Settings, format!("The voice settings in {} cannot be read ({why})", path.display()), "Fix or remove the \"voice\" entry")
}

impl Settings {
    pub fn load() -> Result<Settings, VoiceError> {
        Settings::load_from(&env::config_file())
    }

    fn load_from(path: &Path) -> Result<Settings, VoiceError> {
        #[derive(Default, Deserialize)]
        struct ConfigFile {
            #[serde(default)]
            voice: Option<Settings>,
        }
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
            Err(e) => return Err(wrong(path, e)),
        };
        let config: ConfigFile = serde_json::from_str(&text).map_err(|e| wrong(path, e))?;
        Ok(config.voice.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> Result<Settings, VoiceError> {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config.json");
        std::fs::write(&path, text).unwrap();
        Settings::load_from(&path)
    }

    #[test]
    fn the_engine_takes_its_own_settings_and_passes_over_the_others() {
        let settings = load(r#"{"theme":"dark","voice":{"on":true,"send":false,"language":"de","server":{"url":"http://localhost:1/v1","model":"m"}}}"#).unwrap();
        assert_eq!((settings.language.as_deref(), settings.microphone), (Some("de"), None));
        assert!(!settings.server.unwrap().live);
        assert_eq!(load(r#"{"theme":"dark"}"#).unwrap(), Settings::default());
        assert_eq!(Settings::load_from(Path::new("/nonexistent/config.json")).unwrap(), Settings::default());
    }

    #[test]
    fn settings_that_do_not_parse_say_where_to_look() {
        let error = load(r#"{"voice":{"language":5}}"#).unwrap_err();
        assert!(error.kind == ErrorKind::Settings && error.message.contains("config.json"), "{error}");
    }
}
